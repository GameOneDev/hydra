//! Fork: the 1080p copy of a screenshot on the self-hosted server
//! (capability `screenshots-hd`), a port of v4's
//! `screenshot-hd-copies{,-core}.ts` and `screenshot-hd-copy-uploader.ts`.
//!
//! Without a real subscription, official Hydra takes a screenshot at 720p
//! (STANDARD). A server that offers `screenshots-hd` keeps a 1080p copy of
//! it, and every screenshot read shows the copy instead ([`prefer_copies`]).
//!
//! - The copy is made from the local file after official accepted the
//!   upload; its state is kept on the local record as v4 kept it
//!   (`hdCopy: {state, attempts, nextAttemptAt}`), so v4 records continue.
//! - A failed attempt is retried after 1 min, 5 min, 30 min, 2 h and 6 h,
//!   then skipped; each failure is reported to the server (no local paths).
//! - Official requests are unchanged: the tier stays the real
//!   subscription's, and the copies only replace `imageUrl`, `width` and
//!   `height` in official's answers (never the thumbnail).
//! - The lookup in front of a screenshot read waits at most 3 s once sent;
//!   it is skipped while the server is known to be down or all its slots
//!   are taken, and after a failure none is made on that server for 30 s
//!   (the answer stays official's, kept as `officialImageUrl` when a copy
//!   replaces it).
//! - Every server step of a copy goes out for the account it started with.
//! - Deleting a copy (official's screenshot deleted, moderation blocked it)
//!   is queued on disk per account and sent until the server answers.
//! - Copies made on another device have no local record here: deleting such
//!   a screenshot from here leaves its copy on the server (as in v4).

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hydra_db::Db;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::router::{Target, with_target};
use crate::api::{ApiError, HydraApi, Options};
use crate::game_requests::AuthScope;
use crate::screenshots::compression::compress_for_upload;
use crate::screenshots::local::{LocalScreenshot, state as local_state};
use crate::screenshots::store::LocalScreenshotStore;

pub const FEATURE: &str = "screenshots-hd";
const BASE: &str = "/profile/hd-screenshots";
const EXTRA_KEY: &str = "hdCopy";
/// v4's `HD_COPY_RETRY_DELAYS_MS`.
pub const RETRY_DELAYS_MS: [i64; 5] = [60_000, 300_000, 1_800_000, 7_200_000, 21_600_000];
/// An attempt's lease: no other attempt starts on the record meanwhile.
const LEASE_MS: i64 = 10 * 60_000;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
const LOOKUP_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_LOOKUP: usize = 100;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60);

pub mod copy_state {
    pub const PENDING: &str = "pending";
    pub const UPLOADED: &str = "uploaded";
    pub const SKIPPED: &str = "skipped";
}

/// The copy's state on the local record (`extra.hdCopy`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HdCopy {
    pub state: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_attempt_at: Option<i64>,
    /// The server an uploaded copy is on (its delete goes there, also once
    /// another server or none is set up).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

impl HdCopy {
    fn pending() -> Self {
        HdCopy {
            state: copy_state::PENDING.into(),
            attempts: 0,
            next_attempt_at: None,
            server: None,
        }
    }
}

/// The record's copy state; a v4 `"hdCopy": null` is none.
pub fn copy_of(screenshot: &LocalScreenshot) -> Option<HdCopy> {
    screenshot
        .extra
        .get(EXTRA_KEY)
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

fn set_copy(screenshot: &mut LocalScreenshot, copy: &HdCopy) {
    if let Ok(value) = serde_json::to_value(copy) {
        screenshot.extra.insert(EXTRA_KEY.into(), value);
    }
}

/// Forgets the record's copy state (a screenshot that is no longer
/// published).
pub fn clear(screenshot: &mut LocalScreenshot) {
    screenshot.extra.remove(EXTRA_KEY);
}

/// A server is set up that keeps copies, and the account has no real
/// subscription (which uploads 1080p to official itself).
pub fn should_keep(db: &Db) -> bool {
    super::offers(FEATURE) && !crate::subscription::has_real_active_subscription(db)
}

/// Uploaded at 720p and without a copy yet.
pub fn wants_copy(screenshot: &LocalScreenshot) -> bool {
    screenshot.is_published()
        && screenshot.upload_quality.as_deref() == Some("STANDARD")
        && copy_of(screenshot).is_none()
}

/// After official accepted the upload: the record waits for its copy.
/// True when it does now.
pub fn mark_pending(store: &LocalScreenshotStore, db: &Db, client_id: &str) -> bool {
    if !should_keep(db) {
        return false;
    }
    store
        .update(client_id, |current| {
            if !wants_copy(current) {
                return false;
            }
            set_copy(current, &HdCopy::pending());
            true
        })
        .is_some_and(|record| copy_of(&record).is_some_and(|c| c.state == copy_state::PENDING))
}

/// Waits for its copy, and its next attempt is due.
pub fn is_due(screenshot: &LocalScreenshot, now: i64) -> bool {
    screenshot.is_published()
        && copy_of(screenshot).is_some_and(|copy| {
            copy.state == copy_state::PENDING && copy.next_attempt_at.unwrap_or(0) <= now
        })
}

/// When the next pending copy of `owner` is due (`None`: none waits).
pub fn next_due_at(store: &LocalScreenshotStore, owner: &str) -> Option<i64> {
    store
        .list()
        .into_iter()
        .filter(|s| s.owner_id.as_deref() == Some(owner) && s.is_published())
        .filter_map(|s| copy_of(&s))
        .filter(|copy| copy.state == copy_state::PENDING)
        .map(|copy| copy.next_attempt_at.unwrap_or(0))
        .min()
}

/// The copy state after the `attempts`-th failed attempt.
pub fn plan_after_failure(attempts: u32, now: i64, retryable: bool) -> HdCopy {
    match RETRY_DELAYS_MS.get(attempts.saturating_sub(1) as usize) {
        Some(delay) if retryable => HdCopy {
            state: copy_state::PENDING.into(),
            attempts,
            next_attempt_at: Some(now + delay),
            server: None,
        },
        _ => HdCopy {
            state: copy_state::SKIPPED.into(),
            attempts,
            next_attempt_at: None,
            server: None,
        },
    }
}

/// A failure a later attempt may not hit (no answer, a server error, a
/// timeout, an upload not seen yet, too many requests, a token the server
/// could not check).
pub fn is_retryable(status: Option<u16>) -> bool {
    match status {
        None => true,
        // 401: the server could not check the token with official, which a
        // refreshed token (or the owner's next sign-in) fixes
        Some(status) => status >= 500 || matches!(status, 401 | 408 | 409 | 425 | 429),
    }
}

/// What an attempt did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Uploaded,
    /// Failed; tried again later.
    Retry,
    Skipped,
    /// Not attempted (not due, another account, no server).
    Untouched,
}

/// A failed step: the stage the server records, a message without local
/// paths, and the HTTP status when there was one.
struct Failure {
    stage: &'static str,
    message: String,
    status: Option<u16>,
    /// Skipped without a report (the file is gone).
    silent: bool,
}

impl Failure {
    fn api(stage: &'static str, error: &ApiError) -> Self {
        let status = match error {
            ApiError::Status { status, .. } => Some(*status),
            _ => None,
        };
        Failure {
            stage,
            message: match status {
                Some(status) => format!("HTTP {status}"),
                None => "the server could not be reached".into(),
            },
            status,
            silent: false,
        }
    }
}

fn options(timeout: Duration) -> Options {
    Options {
        needs_auth: true,
        timeout: Some(timeout),
    }
}

fn copy_path(id: &str) -> String {
    format!("{BASE}/{}", crate::screenshots::feed::encode_component(id))
}

/// Makes the copy of a record whose attempt is due, on this thread.
///
/// Every server step goes out for the account the attempt started with: an
/// account change meanwhile stops it, leaves the copy's state alone and
/// gives the lease back, so the owner's next session tries again.
pub fn attempt(store: &LocalScreenshotStore, api: &HydraApi, client_id: &str, now: i64) -> Outcome {
    let Some(record) = store.get(client_id) else {
        return Outcome::Untouched;
    };
    let auth = AuthScope::capture(api);
    let server = super::url();
    let viewer = api.auth_context().map(|context| context.user_id);
    if !is_due(&record, now) || record.owner_id.is_none() || record.owner_id != viewer {
        return Outcome::Untouched;
    }
    let id = record.screenshot_id.clone().unwrap_or_default();
    let owner = record.owner_id.clone();
    let unchanged = |current: &LocalScreenshot| {
        current.owner_id == owner
            && current.is_published()
            && current.screenshot_id.as_deref() == Some(id.as_str())
            && copy_of(current).is_some_and(|c| c.state == copy_state::PENDING)
    };
    if record.moderation_status.as_deref() == Some("BLOCKED") {
        let mut copy = copy_of(&record).unwrap_or_else(HdCopy::pending);
        copy.state = copy_state::SKIPPED.into();
        copy.next_attempt_at = None;
        store.update(client_id, |current| {
            unchanged(current) && {
                set_copy(current, &copy);
                true
            }
        });
        return Outcome::Skipped;
    }
    if !should_keep(api.db()) || crate::test_mode::skip("self-hosted HD screenshot copy") {
        return Outcome::Untouched;
    }
    // the lease
    let leased = store.update(client_id, |current| {
        unchanged(current) && {
            let mut copy = copy_of(current).unwrap_or_else(HdCopy::pending);
            copy.next_attempt_at = Some(now + LEASE_MS);
            set_copy(current, &copy);
            true
        }
    });
    if !leased.as_ref().is_some_and(unchanged) {
        return Outcome::Untouched;
    }
    // the server set up now is still the one the attempt started with
    let same_server = || super::url().map(|u| canonical(&u)) == server.as_deref().map(canonical);
    let give_back = || {
        let before = copy_of(&record).and_then(|c| c.next_attempt_at);
        store.update(client_id, |current| {
            unchanged(current) && {
                let mut copy = copy_of(current).unwrap_or_else(HdCopy::pending);
                copy.next_attempt_at = before;
                set_copy(current, &copy);
                true
            }
        });
    };
    match upload(api, auth, &record, &id, store, client_id, &same_server) {
        Ok(()) if !same_server() => {
            // another server set up while the save was out: the copy may be
            // on the first one (its delete goes there); the next attempt
            // makes it on the new one
            if let Some(owner) = owner.as_deref() {
                queue_delete(api.db(), server.as_deref(), owner, &id);
            }
            give_back();
            Outcome::Untouched
        }
        Ok(()) => {
            // a local file deleted meanwhile leaves a tombstone that still
            // stands for the published screenshot: it keeps the copy
            let owns = |current: &LocalScreenshot| {
                current.owner_id == owner
                    && current.screenshot_id.as_deref() == Some(id.as_str())
                    && (current.is_published() || current.state == local_state::DELETED)
                    && copy_of(current).is_some_and(|c| c.state == copy_state::PENDING)
            };
            let settled = store
                .update(client_id, |current| {
                    owns(current) && {
                        let mut copy = copy_of(current).unwrap_or_else(HdCopy::pending);
                        copy.state = copy_state::UPLOADED.into();
                        copy.next_attempt_at = None;
                        copy.server = server.clone();
                        set_copy(current, &copy);
                        true
                    }
                })
                .and_then(|record| copy_of(&record))
                .is_some_and(|copy| copy.state == copy_state::UPLOADED);
            if !settled && let Some(owner) = owner.as_deref() {
                // forgotten or unpublished meanwhile: no copy without a record
                queue_delete(api.db(), server.as_deref(), owner, &id);
                send_deletes(api);
            }
            Outcome::Uploaded
        }
        Err(_) if !auth.is_current(api) || !same_server() => {
            // another account or server now: the lease goes back, nothing
            // is counted
            give_back();
            Outcome::Untouched
        }
        Err(failure) => {
            let attempts = copy_of(&record).map_or(0, |c| c.attempts) + 1;
            let retryable = !failure.silent && is_retryable(failure.status);
            let next = plan_after_failure(attempts, now, retryable);
            store.update(client_id, |current| {
                unchanged(current) && {
                    set_copy(current, &next);
                    true
                }
            });
            log::warn!(
                target: "hydra/self-hosted",
                "HD copy of {id}: {} ({})",
                failure.message,
                failure.stage
            );
            if !failure.silent {
                report(
                    api,
                    auth,
                    &id,
                    &failure,
                    attempts,
                    next.state == copy_state::PENDING,
                );
            }
            if next.state == copy_state::PENDING {
                Outcome::Retry
            } else {
                Outcome::Skipped
            }
        }
    }
}

fn upload(
    api: &HydraApi,
    auth: AuthScope,
    record: &LocalScreenshot,
    id: &str,
    store: &LocalScreenshotStore,
    client_id: &str,
    same_server: &dyn Fn() -> bool,
) -> Result<(), Failure> {
    let original = std::fs::read(Path::new(&record.path)).map_err(|error| Failure {
        stage: "read",
        message: format!("the screenshot file could not be read ({:?})", error.kind()),
        status: None,
        silent: error.kind() == std::io::ErrorKind::NotFound,
    })?;
    let compressed = compress_for_upload(&original, "CLOUD").map_err(|error| Failure {
        stage: "compress",
        message: error,
        // not retried: the same file compresses the same way
        status: Some(422),
        silent: false,
    })?;
    drop(original);
    let path = copy_path(id);
    let presign = auth
        .request(api, || {
            with_target(Target::SelfHosted, || {
                api.post(
                    &format!("{path}/upload-url"),
                    &json!({ "imageExt": "jpg", "imageLength": compressed.image.len() }),
                    options(Duration::from_secs(30)),
                )
            })
        })
        .map_err(|e| Failure::api("upload-url", &e))?;
    let (Some(upload_url), Some(image_url)) = (
        presign.get("presignedUrl").and_then(Value::as_str),
        presign.get("imageUrl").and_then(Value::as_str),
    ) else {
        return Err(Failure {
            stage: "upload-url",
            message: "the server's answer has no upload URL".into(),
            status: None,
            silent: false,
        });
    };
    if !auth.is_current(api) {
        return Err(Failure::api("upload", &ApiError::NotLoggedIn));
    }
    let response = super::probe::client()
        .put(upload_url)
        .timeout(UPLOAD_TIMEOUT)
        .header("Content-Type", "image/jpeg")
        .body(compressed.image)
        .send()
        .map_err(|_| Failure {
            stage: "upload",
            message: "the upload did not reach the server".into(),
            status: None,
            silent: false,
        })?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(Failure {
            stage: "upload",
            message: format!("HTTP {status}"),
            status: Some(status),
            silent: false,
        });
    }
    // the visibility now, which may have changed during the upload
    let visibility_now = || {
        store
            .get(client_id)
            .map(|current| current.visibility)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "PUBLIC".into())
    };
    let visibility = visibility_now();
    // the save goes to the server set up now: not another one than the
    // attempt's (its caller gives the lease back)
    if !same_server() {
        return Err(Failure {
            stage: "save",
            message: "another server was set up".into(),
            status: None,
            silent: true,
        });
    }
    auth.request(api, || {
        with_target(Target::SelfHosted, || {
            api.put(
                &path,
                &json!({
                    "imageUrl": image_url,
                    "width": compressed.width,
                    "height": compressed.height,
                    "visibility": visibility,
                }),
                options(Duration::from_secs(30)),
            )
        })
    })
    .map_err(|e| Failure::api("save", &e))?;
    // a change mirrored while the save was out found no copy yet (404);
    // a record gone meanwhile has its copy deleted, not made public
    let current = store
        .get(client_id)
        .map(|current| current.visibility)
        .filter(|v| !v.is_empty());
    if let Some(current) = current
        && current != visibility
        && auth.is_current(api)
    {
        set_visibility(api, id, &current);
    }
    Ok(())
}

/// The failure for the server's log (best effort).
fn report(
    api: &HydraApi,
    auth: AuthScope,
    id: &str,
    failure: &Failure,
    attempts: u32,
    will_retry: bool,
) {
    let mut body = json!({
        "stage": failure.stage,
        "message": failure.message,
        "attempts": attempts,
        "willRetry": will_retry,
    });
    if let Some(status) = failure.status {
        body["status"] = json!(status);
    }
    let _ = auth.request(api, || {
        with_target(Target::SelfHosted, || {
            api.post(
                &format!("{}/failure", copy_path(id)),
                &body,
                options(Duration::from_secs(5)),
            )
        })
    });
}

/// Deletes the server's copy of `id`; true when the server answered (a
/// copy it doesn't have is a success there).
pub fn delete(api: &HydraApi, id: &str) -> bool {
    if !super::offers(FEATURE) || crate::test_mode::skip("self-hosted HD screenshot delete") {
        return false;
    }
    with_target(Target::SelfHosted, || {
        api.delete(&copy_path(id), options(Duration::from_secs(10)))
    })
    .is_ok()
}

/// The copies waiting to be deleted, per server and owner (screenshot ids),
/// kept until that server answered: a delete that could not go out (no
/// capabilities yet, the server down or set aside, another account signed
/// in) goes when its server and owner are back. Only the server set up now
/// is sent its own.
const DELETES_SUBLEVEL: &str = "selfHostedHdCopyDeletes";
static DELETES: Mutex<()> = Mutex::new(());

/// One spelling per server (host case, a default port): the queue's keys
/// and the copies' servers compare in it.
fn canonical(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|parsed| parsed.as_str().trim_end_matches('/').to_string())
        .unwrap_or_else(|_| url.to_string())
}

/// The queue's key: the server the copy is on, and its owner.
fn queue_key(url: &str, owner: &str) -> String {
    format!("{} {owner}", canonical(url))
}

/// Remembers that `owner`'s copy of `id` on `server` (the one set up now
/// when the copy doesn't know its own) goes. With neither, there is no
/// server to tell.
pub fn queue_delete(db: &Db, server: Option<&str>, owner: &str, id: &str) {
    let Some(url) = server.map(str::to_string).or_else(super::url) else {
        return;
    };
    let key = queue_key(&url, owner);
    let _held = DELETES.lock().unwrap_or_else(|e| e.into_inner());
    let mut ids: BTreeSet<String> = db.get_in(DELETES_SUBLEVEL, &key).unwrap_or_default();
    if ids.insert(id.to_string())
        && let Err(error) = db.put_in(DELETES_SUBLEVEL, &key, &ids)
    {
        log::warn!(target: "hydra/self-hosted", "HD copy delete of {id}: {error}");
    }
}

/// The signed-in account's queued copies waiting to be deleted on the
/// server set up now.
pub fn queued_deletes(api: &HydraApi) -> Vec<String> {
    let Some(url) = super::url() else {
        return Vec::new();
    };
    let Some(owner) = api.auth_context().map(|context| context.user_id) else {
        return Vec::new();
    };
    let ids: BTreeSet<String> = api
        .db()
        .get_in(DELETES_SUBLEVEL, &queue_key(&url, &owner))
        .unwrap_or_default();
    ids.into_iter().collect()
}

/// Sends the signed-in account's queued deletes to the server set up now,
/// on this thread; true when some are still waiting for it (none set up:
/// false, nothing to wait for).
pub fn send_deletes(api: &HydraApi) -> bool {
    let Some(url) = super::url() else {
        return false;
    };
    // the account first: the owner read after it is this scope's or the
    // scope refuses every request
    let auth = AuthScope::capture(api);
    let Some(owner) = api.auth_context().map(|context| context.user_id) else {
        return false;
    };
    let key = queue_key(&url, &owner);
    let queued: BTreeSet<String> = api.db().get_in(DELETES_SUBLEVEL, &key).unwrap_or_default();
    if queued.is_empty() {
        return false;
    }
    if !super::offers(FEATURE)
        || super::status().error.is_some()
        || crate::test_mode::skip("self-hosted HD screenshot delete")
    {
        return true;
    }
    let mut done = Vec::new();
    for id in &queued {
        // another server set up meanwhile isn't sent this one's
        if super::url().map(|now| canonical(&now)) != Some(canonical(&url)) {
            break;
        }
        let result = auth.request(api, || {
            with_target(Target::SelfHosted, || {
                api.delete(&copy_path(id), options(Duration::from_secs(10)))
            })
        });
        match result {
            Ok(_) | Err(ApiError::Status { status: 404, .. }) => done.push(id.clone()),
            Err(error) => {
                log::warn!(target: "hydra/self-hosted", "HD copy delete of {id}: {error}");
                break;
            }
        }
    }
    let _held = DELETES.lock().unwrap_or_else(|e| e.into_inner());
    let db = api.db();
    let mut ids: BTreeSet<String> = db.get_in(DELETES_SUBLEVEL, &key).unwrap_or_default();
    for id in &done {
        ids.remove(id);
    }
    let saved = if ids.is_empty() {
        db.delete_in(DELETES_SUBLEVEL, &key)
    } else {
        db.put_in(DELETES_SUBLEVEL, &key, &ids)
    };
    if let Err(error) = saved {
        log::warn!(target: "hydra/self-hosted", "HD copy deletes: {error}");
    }
    !ids.is_empty()
}

/// Before official's screenshots are forgotten here: the copies of those
/// that have one are queued for deletion (true when any was).
pub fn queue_deletes_of(store: &LocalScreenshotStore, db: &Db, ids: &[String]) -> bool {
    let mut queued = false;
    for (owner, id, server) in owned_copies(store, ids) {
        queue_delete(db, server.as_deref(), &owner, &id);
        queued = true;
    }
    queued
}

/// The copy's visibility follows the screenshot's (a screenshot without a
/// copy answers 404 there, which is fine).
pub fn set_visibility(api: &HydraApi, id: &str, visibility: &str) {
    if !super::offers(FEATURE) || crate::test_mode::skip("self-hosted HD screenshot visibility") {
        return;
    }
    let result = with_target(Target::SelfHosted, || {
        api.patch(
            &copy_path(id),
            &json!({ "visibility": visibility }),
            options(Duration::from_secs(10)),
        )
    });
    match result {
        Ok(_) | Err(ApiError::Status { status: 404, .. }) => {}
        Err(error) => log::warn!(target: "hydra/self-hosted", "HD copy visibility {id}: {error}"),
    }
}

/// The local record follows a visibility change (v5's edit doesn't keep it
/// on the record), so a copy made later has it.
pub fn remember_visibility(store: &LocalScreenshotStore, id: &str, visibility: &str) {
    if let Some(record) = store.find_by_screenshot_id(id) {
        store.update(&record.client_id, |current| {
            current.visibility != visibility && {
                current.visibility = visibility.to_string();
                true
            }
        });
    }
}

/// Moderation blocked the screenshot: no copy, and the server's goes (true
/// when a delete was queued).
pub fn on_blocked(store: &LocalScreenshotStore, db: &Db, id: &str) -> bool {
    let Some(record) = store.find_by_screenshot_id(id) else {
        return false;
    };
    let Some(mut copy) = copy_of(&record) else {
        return false;
    };
    let had_copy = copy.state == copy_state::UPLOADED || copy.state == copy_state::PENDING;
    if had_copy && copy.server.is_none() && super::url().is_none() {
        // no server to tell: the record keeps its copy, so a block or a
        // forget with a server set up queues the delete
        return false;
    }
    copy.state = copy_state::SKIPPED.into();
    copy.next_attempt_at = None;
    store.update(&record.client_id, |current| {
        set_copy(current, &copy);
        true
    });
    match record.owner_id.as_deref() {
        Some(owner) if had_copy => {
            queue_delete(db, copy.server.as_deref(), owner, id);
            true
        }
        _ => false,
    }
}

/// Of `ids`, those whose local record has (or is making) a copy, with the
/// record's owner and the copy's server when it knows it.
fn owned_copies(
    store: &LocalScreenshotStore,
    ids: &[String],
) -> Vec<(String, String, Option<String>)> {
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    store
        .list_including_deleted()
        .into_iter()
        .filter_map(|s| {
            let copy = copy_of(&s).filter(|c| c.state != copy_state::SKIPPED)?;
            let id = s.screenshot_id.filter(|id| wanted.contains(id.as_str()))?;
            Some((s.owner_id?, id, copy.server))
        })
        .collect()
}

// ---- the copies in front of screenshot reads --------------------------------

fn segments(path: &str) -> Vec<&str> {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    path.split('/').filter(|s| !s.is_empty()).collect()
}

/// A screenshot read (v4's three patterns): `/users/{id}/screenshots[/{sid}]`,
/// `/games/{shop}/{id}/screenshots` and `/profile/screenshots[/{sid}]`.
pub fn is_screenshot_read_path(path: &str) -> bool {
    match segments(path).as_slice() {
        ["users", _, "screenshots"] | ["games", _, _, "screenshots"] => true,
        ["profile", "screenshots"] => true,
        ["users", _, "screenshots", id] | ["profile", "screenshots", id] => !matches!(
            *id,
            "games" | "game-filter" | "presigned-url" | "presigned-urls"
        ),
        _ => false,
    }
}

fn items_of(answer: &Value) -> Vec<&Value> {
    if let Some(items) = answer.as_array() {
        return items.iter().collect();
    }
    if let Some(items) = answer.get("items").and_then(Value::as_array) {
        return items.iter().collect();
    }
    if answer.get("id").and_then(Value::as_str).is_some() {
        return vec![answer];
    }
    Vec::new()
}

/// The screenshots of an answer a copy may replace: (owner id, id), without
/// blocked ones and ones without an image; the owner is the item's, else
/// the path's user, else the viewer's on `/profile/screenshots`.
pub fn collect_refs(path: &str, answer: &Value, viewer: Option<&str>) -> Vec<(String, String)> {
    let parts = segments(path);
    let path_owner = match parts.as_slice() {
        ["users", user, ..] => Some(*user),
        ["profile", ..] => viewer,
        _ => None,
    };
    let mut seen = HashSet::new();
    items_of(answer)
        .into_iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?;
            let image = item.get("imageUrl").and_then(Value::as_str)?;
            if id.is_empty()
                || image.is_empty()
                || item.get("moderationStatus").and_then(Value::as_str) == Some("BLOCKED")
            {
                return None;
            }
            let owner = item
                .get("owner")
                .and_then(|o| o.get("id"))
                .and_then(Value::as_str)
                .filter(|o| !o.is_empty())
                .or(path_owner)?;
            seen.insert(id.to_string())
                .then(|| (owner.to_string(), id.to_string()))
        })
        .collect()
}

fn usable_copy(copy: &Value) -> Option<(&str, f64, f64)> {
    let url = copy.get("url").and_then(Value::as_str)?;
    let width = copy.get("width").and_then(Value::as_f64)?;
    let height = copy.get("height").and_then(Value::as_f64)?;
    let http = url.starts_with("https://") || url.starts_with("http://");
    (http && width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
        .then_some((url, width, height))
}

/// Official's own image of an item a copy replaced (the fallback when the
/// copy can't be loaded).
pub const OFFICIAL_IMAGE_KEY: &str = "officialImageUrl";

/// Official's image of a screenshot answer whose image is the server's copy.
pub fn official_image_url(item: &Value) -> Option<String> {
    item.get(OFFICIAL_IMAGE_KEY)
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
}

/// Puts the copies (by screenshot id) in the answer: `imageUrl`, `width`
/// and `height` together, official's image kept as [`OFFICIAL_IMAGE_KEY`];
/// the thumbnail stays official's.
pub fn apply_copies(answer: &mut Value, copies: &Map<String, Value>) {
    let mut apply = |item: &mut Value| {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some((url, width, height)) = copies.get(id).and_then(usable_copy) else {
            return;
        };
        let url = url.to_string();
        if item.get(OFFICIAL_IMAGE_KEY).is_none() {
            item[OFFICIAL_IMAGE_KEY] = item["imageUrl"].clone();
        }
        item["imageUrl"] = json!(url);
        item["width"] = json!(width);
        item["height"] = json!(height);
    };
    if let Some(items) = answer.as_array_mut() {
        items.iter_mut().for_each(&mut apply);
    } else if let Some(items) = answer.get_mut("items").and_then(Value::as_array_mut) {
        items.iter_mut().for_each(&mut apply);
    } else if answer.get("id").is_some() {
        apply(answer);
    }
}

/// When the last lookup failed, and on which server (none for
/// [`LOOKUP_COOLDOWN`] after, unless the server changed).
pub struct Cooldown(Mutex<Option<(Instant, Option<String>)>>);

impl Cooldown {
    pub const fn new() -> Self {
        Cooldown(Mutex::new(None))
    }

    fn cooling(&self) -> bool {
        let url = super::url();
        self.0
            .lock()
            .map(|at| {
                at.as_ref()
                    .is_some_and(|(at, on)| *on == url && at.elapsed() < LOOKUP_COOLDOWN)
            })
            .unwrap_or(false)
    }

    fn start(&self) {
        if let Ok(mut at) = self.0.lock() {
            *at = Some((Instant::now(), super::url()));
        }
    }
}

impl Default for Cooldown {
    fn default() -> Self {
        Self::new()
    }
}

static LOOKUP: Cooldown = Cooldown::new();

/// The server's copies in a screenshot read's answer (`HydraApi::get`).
pub fn prefer_copies(api: &HydraApi, path: &str, answer: &mut Value) {
    prefer_copies_with(api, path, answer, &LOOKUP);
}

pub fn prefer_copies_with(api: &HydraApi, path: &str, answer: &mut Value, cooldown: &Cooldown) {
    if !is_screenshot_read_path(path)
        || !api.is_logged_in()
        || !super::offers(FEATURE)
        || cooldown.cooling()
    {
        return;
    }
    // official's answer is in hand: a server known to be down, or one whose
    // slots are all taken, doesn't hold it back
    if super::status().error.is_some() {
        super::nudge();
        return;
    }
    if !crate::api_gate::server_has_room() {
        return;
    }
    let viewer = api.auth_context().map(|context| context.user_id);
    let refs = collect_refs(path, answer, viewer.as_deref());
    if refs.is_empty() {
        return;
    }
    let mut copies = Map::new();
    for chunk in refs.chunks(MAX_LOOKUP) {
        let screenshots: Vec<Value> = chunk
            .iter()
            .map(|(user_id, id)| json!({ "userId": user_id, "id": id }))
            .collect();
        let result = with_target(Target::SelfHosted, || {
            api.post(
                &format!("{BASE}/lookup"),
                &json!({ "screenshots": screenshots }),
                options(LOOKUP_TIMEOUT),
            )
        });
        match result {
            Ok(found) => {
                if let Some(items) = found.get("items").and_then(Value::as_object) {
                    copies.extend(items.clone());
                }
            }
            Err(error) => {
                log::warn!(target: "hydra/self-hosted", "HD copy lookup: {error}");
                cooldown.start();
                return;
            }
        }
    }
    apply_copies(answer, &copies);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_reads_are_recognised() {
        for path in [
            "/users/u/screenshots?take=24",
            "/users/u/screenshots/s1",
            "/games/steam/1/screenshots?sort=top",
            "/profile/screenshots?shop=steam&objectId=1",
            "/profile/screenshots/s1",
        ] {
            assert!(is_screenshot_read_path(path), "{path}");
        }
        for path in [
            "/users/u/screenshots/games",
            "/users/u/screenshots/s1/comments",
            "/users/u/screenshots/s1/like",
            "/profile/screenshots/s1/complete",
            "/users/u",
            "/profile/hd-screenshots/lookup",
        ] {
            assert!(!is_screenshot_read_path(path), "{path}");
        }
    }

    #[test]
    fn refs_skip_blocked_and_imageless_items_and_find_their_owner() {
        let answer = json!({ "items": [
            { "id": "a", "imageUrl": "https://o/a.jpg", "owner": { "id": "owner-a" } },
            { "id": "b", "imageUrl": "https://o/b.jpg" },
            { "id": "c", "imageUrl": "https://o/c.jpg", "moderationStatus": "BLOCKED" },
            { "id": "d", "imageUrl": "" },
            { "id": "a", "imageUrl": "https://o/a.jpg", "owner": { "id": "owner-a" } },
        ] });
        assert_eq!(
            collect_refs("/users/u1/screenshots", &answer, Some("me")),
            vec![
                ("owner-a".to_string(), "a".to_string()),
                ("u1".to_string(), "b".to_string()),
            ]
        );
        // the viewer's own list
        assert_eq!(
            collect_refs("/profile/screenshots", &answer, Some("me"))[1],
            ("me".to_string(), "b".to_string())
        );
        // a game's list: only items that name their owner
        assert_eq!(
            collect_refs("/games/steam/1/screenshots", &answer, Some("me")).len(),
            1
        );
    }

    #[test]
    fn copies_replace_the_image_and_its_size_only() {
        let mut answer = json!({ "items": [
            { "id": "a", "imageUrl": "https://o/a.jpg", "thumbnailUrl": "https://o/a-t.jpg", "width": 1280, "height": 720 },
            { "id": "b", "imageUrl": "https://o/b.jpg", "width": 1280, "height": 720 },
            { "id": "c", "imageUrl": "https://o/c.jpg", "width": 1280, "height": 720 },
            { "id": "d", "imageUrl": "https://o/d.jpg", "width": 1280, "height": 720 },
        ] });
        let copies = json!({
            "a": { "url": "https://s/a.jpg", "width": 1920, "height": 1080 },
            "b": { "url": "ftp://s/b.jpg", "width": 1920, "height": 1080 },
            "c": { "url": "https://s/c.jpg", "width": 0, "height": 1080 },
            "x": { "url": "https://s/x.jpg", "width": 1920, "height": 1080 },
        });
        apply_copies(&mut answer, copies.as_object().unwrap());
        let items = &answer["items"];
        assert_eq!(items[0]["imageUrl"], "https://s/a.jpg");
        assert_eq!(items[0]["width"], 1920.0);
        assert_eq!(items[0]["thumbnailUrl"], "https://o/a-t.jpg");
        assert_eq!(
            official_image_url(&items[0]).as_deref(),
            Some("https://o/a.jpg")
        );
        assert_eq!(official_image_url(&items[1]), None);
        for i in 1..4 {
            assert_eq!(items[i]["width"], 1280, "{i}");
        }
        // a single screenshot
        let mut one = json!({ "id": "a", "imageUrl": "https://o/a.jpg" });
        apply_copies(&mut one, copies.as_object().unwrap());
        assert_eq!(one["imageUrl"], "https://s/a.jpg");
    }

    #[test]
    fn failures_are_retried_on_v4s_schedule_then_skipped() {
        let delays: Vec<Option<i64>> = (1..=5)
            .map(|attempts| plan_after_failure(attempts, 1_000, true).next_attempt_at)
            .collect();
        assert_eq!(
            delays,
            RETRY_DELAYS_MS
                .iter()
                .map(|d| Some(1_000 + d))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            plan_after_failure(6, 1_000, true).state,
            copy_state::SKIPPED
        );
        assert_eq!(
            plan_after_failure(1, 1_000, false).state,
            copy_state::SKIPPED
        );
        for status in [
            None,
            Some(503),
            Some(401),
            Some(408),
            Some(409),
            Some(425),
            Some(429),
        ] {
            assert!(is_retryable(status), "{status:?}");
        }
        for status in [400, 403, 404, 413] {
            assert!(!is_retryable(Some(status)), "{status}");
        }
    }

    #[test]
    fn a_v4_copy_state_round_trips_and_its_null_is_none() {
        let mut record: LocalScreenshot = serde_json::from_value(json!({
            "clientId": "c1", "shop": "steam", "gameTitle": "t", "path": "/x.png",
            "capturedAt": 1, "width": 1, "height": 1, "state": "uploaded",
            "screenshotId": "s1", "uploadQuality": "STANDARD",
            "hdCopy": { "state": "pending", "attempts": 0, "nextAttemptAt": null },
        }))
        .expect("record");
        assert_eq!(copy_of(&record), Some(HdCopy::pending()));
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(
            value["hdCopy"],
            json!({ "state": "pending", "attempts": 0, "nextAttemptAt": null })
        );
        record.extra.insert("hdCopy".into(), Value::Null);
        assert_eq!(copy_of(&record), None);
        assert!(wants_copy(&record));
        record.upload_quality = Some("CLOUD".into());
        assert!(!wants_copy(&record));
    }

    mod http {
        use super::*;
        use crate::self_hosted::test_server::{self, Recorded, requests, serve_requests};
        use crate::self_hosted::with_test_state;
        use std::sync::{Arc, Mutex as StdMutex};

        fn temp_dir(name: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!(
                "hydra-hd-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn open_store(dir: &Path) -> LocalScreenshotStore {
            LocalScreenshotStore::new(Arc::new(Db::open(dir.join("db")).expect("db")))
        }

        fn image(dir: &Path) -> String {
            let path = dir.join("shot.png");
            image::RgbImage::from_pixel(64, 36, image::Rgb([200, 40, 90]))
                .save(&path)
                .unwrap();
            path.to_string_lossy().into_owned()
        }

        fn record(owner: &str, path: &str) -> LocalScreenshot {
            serde_json::from_value(json!({
                "clientId": "c1", "ownerId": owner, "shop": "steam", "gameTitle": "t",
                "path": path, "capturedAt": 1, "width": 64, "height": 36,
                "state": "uploaded", "screenshotId": "s1", "uploadQuality": "STANDARD",
                "visibility": "FRIENDS",
                "hdCopy": { "state": "pending", "attempts": 0, "nextAttemptAt": null },
            }))
            .expect("record")
        }

        /// A server answering the upload steps; `upload_url` is the status
        /// of the upload-url step.
        fn server(upload_url: u16) -> (String, test_server::Log) {
            server_with(upload_url, |_| {})
        }

        /// [`server`], running `hook` on each request before answering it.
        fn server_with(
            upload_url: u16,
            hook: impl Fn(&Recorded) + Send + 'static,
        ) -> (String, test_server::Log) {
            let base = Arc::new(StdMutex::new(String::new()));
            let seen = base.clone();
            let (url, log) = serve_requests(move |r: &Recorded| {
                hook(r);
                let base = seen.lock().unwrap().clone();
                if r.path.ends_with("/upload-url") {
                    let body = json!({
                        "presignedUrl": format!("{base}/storage/k"),
                        "imageUrl": format!("{base}/images/k"),
                    });
                    (upload_url, body.to_string())
                } else {
                    (200, r#"{"ok":true}"#.into())
                }
            });
            *base.lock().unwrap() = url.clone();
            (url, log)
        }

        fn calls(log: &test_server::Log) -> Vec<String> {
            requests(log)
                .into_iter()
                .map(|r| format!("{} {}", r.method, r.path))
                .collect()
        }

        #[test]
        fn a_copy_is_uploaded_saved_and_settled() {
            let dir = temp_dir("ok");
            let store = open_store(&dir);
            store.put(record("owner-ok", &image(&dir))).unwrap();
            let (url, log) = server(200);
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-ok");
            let outcome = with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Uploaded);
            assert_eq!(
                calls(&log),
                vec![
                    "POST /profile/hd-screenshots/s1/upload-url",
                    "PUT /storage/k",
                    "PUT /profile/hd-screenshots/s1",
                ]
            );
            let saved = &requests(&log)[2].body;
            assert_eq!(saved["visibility"], "FRIENDS");
            assert_eq!(saved["imageUrl"], format!("{url}/images/k"));
            let copy = copy_of(&store.get("c1").unwrap()).unwrap();
            assert_eq!(copy.state, copy_state::UPLOADED);
            assert_eq!(copy.server.as_deref(), Some(url.as_str()));
        }

        #[test]
        fn a_server_error_is_retried_and_reported_a_refusal_skipped() {
            let dir = temp_dir("retry");
            let store = open_store(&dir);
            store.put(record("owner-retry", &image(&dir))).unwrap();
            let (url, log) = server(503);
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-retry");
            let state = test_server::server_state(&url, &[FEATURE]);
            let outcome = with_test_state(state.clone(), || attempt(&store, &api, "c1", 1_000));
            assert_eq!(outcome, Outcome::Retry);
            let copy = copy_of(&store.get("c1").unwrap()).unwrap();
            assert_eq!(copy.attempts, 1);
            assert_eq!(copy.next_attempt_at, Some(61_000));
            assert_eq!(
                calls(&log),
                vec![
                    "POST /profile/hd-screenshots/s1/upload-url",
                    "POST /profile/hd-screenshots/s1/failure",
                ]
            );
            assert_eq!(requests(&log)[1].body["willRetry"], true);
            // not due yet
            let outcome = with_test_state(state.clone(), || attempt(&store, &api, "c1", 2_000));
            assert_eq!(outcome, Outcome::Untouched);

            let dir = temp_dir("refused");
            let store = open_store(&dir);
            store.put(record("owner-retry", &image(&dir))).unwrap();
            let (url, _log) = server(400);
            let state = test_server::server_state(&url, &[FEATURE]);
            let outcome = with_test_state(state, || attempt(&store, &api, "c1", 1_000));
            assert_eq!(outcome, Outcome::Skipped);
        }

        #[test]
        fn a_missing_file_another_owner_or_no_capability_sends_nothing() {
            let (url, log) = server(200);
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-none");
            let dir = temp_dir("none");
            let store = open_store(&dir);
            store
                .put(record(
                    "owner-none",
                    &dir.join("gone.png").to_string_lossy(),
                ))
                .unwrap();
            let outcome = with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Skipped);

            let dir = temp_dir("other");
            let store = open_store(&dir);
            store.put(record("someone-else", &image(&dir))).unwrap();
            let outcome = with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Untouched);

            let dir = temp_dir("nocap");
            let store = open_store(&dir);
            store.put(record("owner-none", &image(&dir))).unwrap();
            let outcome = with_test_state(test_server::server_state(&url, &[]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Untouched);
            assert!(calls(&log).is_empty(), "{:?}", calls(&log));
        }

        #[test]
        fn screenshot_reads_show_the_servers_copies() {
            let (official, _) = serve_requests(|_| {
                (
                    200,
                    r#"{"items":[{"id":"s1","imageUrl":"https://o/s1.jpg","width":1280,"height":720}]}"#
                        .into(),
                )
            });
            let (server, log) = serve_requests(|_| {
                (
                    200,
                    r#"{"items":{"s1":{"url":"https://s/s1.jpg","width":1920,"height":1080}}}"#
                        .into(),
                )
            });
            let api = HydraApi::for_tests(&official, "viewer-hd");
            let page = with_test_state(test_server::server_state(&server, &[FEATURE]), || {
                api.get("/users/u1/screenshots", &[], Options::default())
            })
            .expect("page");
            assert_eq!(page["items"][0]["imageUrl"], "https://s/s1.jpg");
            let lookup = &requests(&log)[0];
            assert_eq!(lookup.path, "/profile/hd-screenshots/lookup");
            assert_eq!(
                lookup.body,
                json!({ "screenshots": [{ "userId": "u1", "id": "s1" }] })
            );
            // without the capability: no lookup
            let page = with_test_state(test_server::server_state(&server, &[]), || {
                api.get("/users/u1/screenshots", &[], Options::default())
            })
            .expect("page");
            assert_eq!(page["items"][0]["imageUrl"], "https://o/s1.jpg");
            assert_eq!(requests(&log).len(), 1);
        }

        #[test]
        fn a_failed_lookup_keeps_officials_answer_and_cools_down() {
            let (server, log) = serve_requests(|_| (500, "{}".into()));
            let api = HydraApi::for_tests("http://127.0.0.1:9", "viewer-cool");
            let cooldown = Cooldown::new();
            let page = json!({ "items": [{ "id": "s1", "imageUrl": "https://o/s1.jpg" }] });
            with_test_state(test_server::server_state(&server, &[FEATURE]), || {
                for _ in 0..2 {
                    let mut answer = page.clone();
                    prefer_copies_with(&api, "/profile/screenshots", &mut answer, &cooldown);
                    assert_eq!(answer, page);
                }
            });
            assert_eq!(requests(&log).len(), 1, "one lookup, then the cooldown");
        }
        fn open_store_at(db: Arc<Db>) -> LocalScreenshotStore {
            LocalScreenshotStore::new(db)
        }

        #[test]
        fn an_account_change_mid_attempt_stops_it_and_gives_the_lease_back() {
            let dir = temp_dir("switch");
            let db = Arc::new(Db::open(dir.join("db")).expect("db"));
            let store = open_store_at(db.clone());
            store.put(record("owner-switch", &image(&dir))).unwrap();
            let api = Arc::new(HydraApi::for_tests("http://127.0.0.1:9", "owner-switch"));
            let signed_out = api.clone();
            let (url, log) = server_with(200, move |r| {
                if r.path.ends_with("/upload-url") {
                    signed_out.clear_session();
                }
            });
            let outcome = with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Untouched);
            // no save, no failure report under the other account
            assert_eq!(
                calls(&log),
                vec!["POST /profile/hd-screenshots/s1/upload-url"]
            );
            let copy = copy_of(&store.get("c1").unwrap()).unwrap();
            assert_eq!(copy, HdCopy::pending(), "untouched, the lease given back");
        }

        #[test]
        fn a_local_file_deleted_during_the_upload_keeps_its_copy() {
            let dir = temp_dir("tombstone");
            let db = Arc::new(Db::open(dir.join("db")).expect("db"));
            let store = Arc::new(open_store_at(db.clone()));
            store.put(record("owner-tomb", &image(&dir))).unwrap();
            // the same store (it keeps its records in memory)
            let deleting = store.clone();
            let (url, log) = server_with(200, move |r| {
                if r.method == "PUT" && r.path == "/profile/hd-screenshots/s1" {
                    deleting.update("c1", |current| {
                        current.state = local_state::DELETED.into();
                        true
                    });
                }
            });
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-tomb");
            let outcome = with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Uploaded);
            assert!(!calls(&log).iter().any(|c| c.starts_with("DELETE")));
            let tombstone = store.get("c1").unwrap();
            assert_eq!(tombstone.state, local_state::DELETED);
            assert_eq!(copy_of(&tombstone).unwrap().state, copy_state::UPLOADED);
            assert!(queued_deletes(&api).is_empty());
        }

        #[test]
        fn a_visibility_change_during_the_save_follows_the_copy() {
            let dir = temp_dir("visibility");
            let db = Arc::new(Db::open(dir.join("db")).expect("db"));
            let store = Arc::new(open_store_at(db.clone()));
            store.put(record("owner-vis", &image(&dir))).unwrap();
            // the same store (it keeps its records in memory)
            let changing = store.clone();
            let (url, log) = server_with(200, move |r| {
                if r.method == "PUT" && r.path == "/profile/hd-screenshots/s1" {
                    changing.update("c1", |current| {
                        current.visibility = "PRIVATE".into();
                        true
                    });
                }
            });
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-vis");
            let outcome = with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            assert_eq!(outcome, Outcome::Uploaded);
            let seen = requests(&log);
            assert_eq!(seen[2].body["visibility"], "FRIENDS");
            assert_eq!(seen[3].method, "PATCH");
            assert_eq!(seen[3].body, json!({ "visibility": "PRIVATE" }));
        }

        #[test]
        fn a_record_forgotten_during_the_save_gets_no_visibility_fix() {
            let dir = temp_dir("forgotten");
            let db = Arc::new(Db::open(dir.join("db")).expect("db"));
            let store = Arc::new(open_store_at(db.clone()));
            store.put(record("owner-gone", &image(&dir))).unwrap();
            let forgetting = store.clone();
            let (url, log) = server_with(200, move |r| {
                if r.method == "PUT" && r.path == "/profile/hd-screenshots/s1" {
                    forgetting.delete("c1");
                }
            });
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-gone");
            with_test_state(test_server::server_state(&url, &[FEATURE]), || {
                attempt(&store, &api, "c1", 1_000)
            });
            let seen = calls(&log);
            // the copy goes, it isn't made public first
            assert!(!seen.iter().any(|c| c.starts_with("PATCH")), "{seen:?}");
            assert!(
                seen.contains(&"DELETE /profile/hd-screenshots/s1".to_string()),
                "{seen:?}"
            );
        }

        #[test]
        fn deletes_wait_for_the_server_and_their_owner() {
            let dir = temp_dir("deletes");
            let failing = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let fails = failing.clone();
            let (url, log) = serve_requests(move |_| {
                if fails.load(std::sync::atomic::Ordering::SeqCst) {
                    (503, "{}".into())
                } else {
                    (200, "{}".into())
                }
            });
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-del");
            let db = api.db();
            queue_delete(db, Some(&url), "owner-del", "s1");
            queue_delete(db, Some(&url), "owner-del", "s2");
            queue_delete(db, Some(&url), "someone-else", "s3");
            let state = test_server::server_state(&url, &[FEATURE]);
            // no capability yet: kept, nothing sent
            with_test_state(test_server::server_state(&url, &[]), || {
                assert!(send_deletes(&api));
            });
            assert!(requests(&log).is_empty());
            // the server fails: kept, and the batch stops at the first failure
            with_test_state(state.clone(), || assert!(send_deletes(&api)));
            assert_eq!(calls(&log), vec!["DELETE /profile/hd-screenshots/s1"]);
            failing.store(false, std::sync::atomic::Ordering::SeqCst);
            with_test_state(state.clone(), || {
                assert!(!send_deletes(&api));
                assert_eq!(queued_deletes(&api), Vec::<String>::new());
            });
            assert!(!calls(&log).iter().any(|c| c.ends_with("/s3")));
            let other: BTreeSet<String> = db
                .get_in(DELETES_SUBLEVEL, &queue_key(&url, "someone-else"))
                .unwrap();
            assert!(other.contains("s3"));
            drop(dir);
        }

        #[test]
        fn deletes_go_to_the_server_their_copy_is_on() {
            let (first, first_log) = serve_requests(|_| (200, "{}".into()));
            let (second, second_log) = serve_requests(|_| (200, "{}".into()));
            let api = HydraApi::for_tests("http://127.0.0.1:9", "owner-two");
            let db = api.db();
            queue_delete(db, Some(&first), "owner-two", "s1");
            // another server set up: it isn't sent the first one's, and
            // nothing waits for it
            with_test_state(test_server::server_state(&second, &[FEATURE]), || {
                assert!(queued_deletes(&api).is_empty());
                assert!(!send_deletes(&api));
            });
            // no server: nothing to send, nothing to wait for
            assert!(!send_deletes(&api));
            assert!(requests(&second_log).is_empty());
            // the first one back: it gets its delete
            with_test_state(test_server::server_state(&first, &[FEATURE]), || {
                assert!(!send_deletes(&api));
            });
            assert_eq!(calls(&first_log), vec!["DELETE /profile/hd-screenshots/s1"]);
        }

        #[test]
        fn one_server_spelled_differently_has_one_queue() {
            assert_eq!(
                queue_key("https://Cloud.Example.com:443/", "o"),
                queue_key("https://cloud.example.com", "o")
            );
            assert_ne!(
                queue_key("https://cloud.example.com", "o"),
                queue_key("https://other.example.com", "o")
            );
        }

        #[test]
        fn a_block_with_no_server_to_tell_keeps_the_copy() {
            let dir = temp_dir("blocked-none");
            let db = Arc::new(Db::open(dir.join("db")).expect("db"));
            let store = open_store_at(db.clone());
            let mut uploaded = record("owner-none", &image(&dir));
            // a copy from before records kept their server
            uploaded.extra.insert(
                EXTRA_KEY.into(),
                json!({ "state": "uploaded", "attempts": 1, "nextAttemptAt": null }),
            );
            store.put(uploaded).unwrap();
            assert!(!on_blocked(&store, &db, "s1"));
            assert_eq!(
                copy_of(&store.get("c1").unwrap()).unwrap().state,
                copy_state::UPLOADED
            );
        }

        #[test]
        fn a_blocked_or_forgotten_screenshot_queues_its_copys_delete() {
            let dir = temp_dir("blocked");
            let db = Arc::new(Db::open(dir.join("db")).expect("db"));
            let store = open_store_at(db.clone());
            let mut uploaded = record("owner-blk", &image(&dir));
            // the copy knows its server: queued for it with none set up now
            uploaded.extra.insert(
                EXTRA_KEY.into(),
                json!({ "state": "uploaded", "attempts": 1, "nextAttemptAt": null, "server": "http://srv" }),
            );
            store.put(uploaded).unwrap();
            let key = queue_key("http://srv", "owner-blk");
            assert!(queue_deletes_of(&store, &db, &["s1".into(), "x".into()]));
            let queued: BTreeSet<String> = db.get_in(DELETES_SUBLEVEL, &key).unwrap();
            assert_eq!(queued.into_iter().collect::<Vec<_>>(), vec!["s1"]);
            db.delete_in(DELETES_SUBLEVEL, &key).unwrap();
            assert!(on_blocked(&store, &db, "s1"));
            assert_eq!(
                copy_of(&store.get("c1").unwrap()).unwrap().state,
                copy_state::SKIPPED
            );
            let queued: BTreeSet<String> = db.get_in(DELETES_SUBLEVEL, &key).unwrap();
            assert!(queued.contains("s1"));
            // skipped now: nothing more to delete
            db.delete_in(DELETES_SUBLEVEL, &key).unwrap();
            assert!(!queue_deletes_of(&store, &db, &["s1".into()]));
        }

        #[test]
        fn a_server_known_to_be_down_holds_no_read_back() {
            let (server, log) = serve_requests(|_| (200, r#"{"items":{}}"#.into()));
            let api = HydraApi::for_tests("http://127.0.0.1:9", "viewer-down");
            let page = json!({ "items": [{ "id": "s1", "imageUrl": "https://o/s1.jpg" }] });
            let mut answer = page.clone();
            crate::self_hosted::with_test_status_error(|| {
                with_test_state(test_server::server_state(&server, &[FEATURE]), || {
                    prefer_copies_with(&api, "/profile/screenshots", &mut answer, &Cooldown::new())
                })
            });
            assert_eq!(answer, page);
            assert!(requests(&log).is_empty());
        }

        #[test]
        fn another_server_isnt_held_by_the_last_ones_cooldown() {
            let (down, _) = serve_requests(|_| (500, "{}".into()));
            let (up, log) = serve_requests(|_| (200, r#"{"items":{}}"#.into()));
            let api = HydraApi::for_tests("http://127.0.0.1:9", "viewer-switch");
            let cooldown = Cooldown::new();
            let page = json!({ "items": [{ "id": "s1", "imageUrl": "https://o/s1.jpg" }] });
            with_test_state(test_server::server_state(&down, &[FEATURE]), || {
                prefer_copies_with(&api, "/profile/screenshots", &mut page.clone(), &cooldown);
                assert!(cooldown.cooling());
            });
            with_test_state(test_server::server_state(&up, &[FEATURE]), || {
                assert!(!cooldown.cooling());
                prefer_copies_with(&api, "/profile/screenshots", &mut page.clone(), &cooldown);
            });
            assert_eq!(requests(&log).len(), 1);
        }
    }
}
