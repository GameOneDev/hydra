//! Fork: the app side of the self-hosted server's 1080p screenshot copies
//! (`hydra_core::self_hosted::hd_screenshots`).
//!
//! One worker thread of its own makes the copies, so the official upload
//! worker is never held by the server: woken after an upload official took
//! at 720p, when the server starts offering `screenshots-hd`, and on its own
//! schedule for retries (at least a minute apart). The visibility, delete
//! and moderation mirrors run on short threads of their own.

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
        let Some(service) = service() else { return };
        next = with_priority(Priority::Background, || run(&service));
    }
}

/// The owner's due copies, one at a time; when to look again.
fn run(service: &Service) -> Option<Duration> {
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
    if status != "BLOCKED" || !hydra_core::self_hosted::offers(hd::FEATURE) {
        return;
    }
    let Some(service) = service() else { return };
    let id = screenshot_id.to_string();
    std::thread::spawn(move || {
        with_priority(Priority::Background, || {
            hd::on_blocked(&service.store, &service.api, &id)
        })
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

/// Screenshots official deleted: the copies of those that had one.
pub(crate) fn before_forget(service: &Service, screenshot_ids: &[String]) {
    if !hydra_core::self_hosted::offers(hd::FEATURE) {
        return;
    }
    let ids = hd::ids_with_copies(&service.store, screenshot_ids);
    if ids.is_empty() {
        return;
    }
    let api = service.api.clone();
    std::thread::spawn(move || {
        with_priority(Priority::Background, || {
            for id in ids {
                hd::delete(&api, &id);
            }
        })
    });
}
