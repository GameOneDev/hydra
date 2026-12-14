//! Fork: the app side of the self-hosted server's 1080p screenshot copies
//! (`hydra_core::self_hosted::hd_screenshots`).
//!
//! One worker thread of its own makes the copies, so the official upload
//! worker is never held by the server: woken after an upload official took
//! at 720p, when the server starts offering `screenshots-hd`, and on its own
//! schedule for retries (at least a minute apart). It also sends the copy
//! deletes, which are queued on disk until the server takes them. The
//! visibility mirror runs on short threads of its own.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use hydra_core::api_gate::{Priority, with_priority};
use hydra_core::self_hosted::hd_screenshots as hd;

use super::{Service, service};

/// The floor of the worker's own wake-ups (v4's `MIN_HD_COPY_RUN_DELAY_MS`).
const MIN_WAKE: Duration = Duration::from_secs(60);

static WAKE: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Runs the due copies now (starting the worker the first time).
pub(crate) fn wake() {
    if hydra_core::test_mode::skip("self-hosted HD screenshot copies") {
        return;
    }
    let sender = WAKE.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<()>();
        let spawned = std::thread::Builder::new()
            .name("self-hosted-hd-copies".into())
            .spawn(move || worker(receiver));
        if let Err(error) = spawned {
            log::warn!(target: "hydra/self-hosted", "HD copies: {error}");
        }
        Mutex::new(sender)
    });
    if let Ok(sender) = sender.lock() {
        let _ = sender.send(());
    }
}

fn worker(receiver: mpsc::Receiver<()>) {
    let mut next: Option<Duration> = None;
    loop {
        let woke = match next {
            Some(delay) => receiver.recv_timeout(delay),
            None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if woke == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        while receiver.try_recv().is_ok() {}
        // woken before the service started (the first sign-in): the next
        // wake, from `screenshots::init`, finds it
        let Some(service) = service() else {
            next = None;
            continue;
        };
        next = with_priority(Priority::Background, || run(&service));
    }
}

/// How often deletes the server didn't take are tried again.
const DELETE_RETRY: Duration = Duration::from_secs(5 * 60);

/// The owner's queued deletes, then their due copies, one at a time; when
/// to look again.
fn run(service: &Service) -> Option<Duration> {
    let deletes_left = hd::send_deletes(&service.api).then_some(DELETE_RETRY);
    let copies = run_copies(service);
    match (copies, deletes_left) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn run_copies(service: &Service) -> Option<Duration> {
    let owner = service.owner_id()?;
    if !hd::should_keep(&service.db) {
        return None;
    }
    let now = now_ms();
    for screenshot in service.store.list() {
        if screenshot.owner_id.as_deref() != Some(owner.as_str()) || !hd::is_due(&screenshot, now) {
            continue;
        }
        if service.owner_id().as_deref() != Some(owner.as_str()) {
            return None;
        }
        hd::attempt(
            &service.store,
            &service.api,
            &screenshot.client_id,
            now_ms(),
        );
    }
    let due = hd::next_due_at(&service.store, &owner)?;
    Some(Duration::from_millis((due - now_ms()).max(0) as u64).max(MIN_WAKE))
}

/// After official took the upload: its copy, when one is wanted.
pub(crate) fn after_upload(service: &Service, client_id: &str) {
    if hd::mark_pending(&service.store, &service.db, client_id) {
        wake();
    }
}

/// Moderation blocked a screenshot: its copy goes.
pub(crate) fn on_moderated(screenshot_id: &str, status: &str) {
    if status != "BLOCKED" {
        return;
    }
    let Some(service) = service() else { return };
    let id = screenshot_id.to_string();
    // queued also with no server set up now: the copy knows its own
    std::thread::spawn(move || {
        if hd::on_blocked(&service.store, &service.db, &id) && hydra_core::self_hosted::is_enabled()
        {
            wake();
        }
    });
}

/// A visibility change official accepted: the copy and the local record
/// follow it.
pub(crate) fn after_visibility(screenshot_id: &str, visibility: &str) {
    let Some(service) = service() else { return };
    let (id, visibility) = (screenshot_id.to_string(), visibility.to_string());
    std::thread::spawn(move || {
        hd::remember_visibility(&service.store, &id, &visibility);
        if hydra_core::self_hosted::offers(hd::FEATURE) {
            with_priority(Priority::Background, || {
                hd::set_visibility(&service.api, &id, &visibility)
            });
        }
    });
}

/// Screenshots official deleted: the copies of those that had one (queued
/// until the server takes the delete).
pub(crate) fn before_forget(service: &Service, screenshot_ids: &[String]) {
    // queued also with no server set up now: the copy knows its own
    if hd::queue_deletes_of(&service.store, &service.db, screenshot_ids)
        && hydra_core::self_hosted::is_enabled()
    {
        wake();
    }
}
