//! Fork: copies of the achievement writes on the self-hosted server
//! (capability `achievements`, and `achievements-combined` for the game
//! links), a port of v4's dual write (`merge-achievements.ts`), its reset
//! mirror, and its Steam, Epic and game-link mirrors.
//!
//! Official Hydra gets exactly what v5 sends; the server gets its own copy,
//! with the game's `objectId`, `shop` and `hasActiveSteamImport`, which its
//! profile pages and the combined view key on.
//!
//! - One FIFO worker thread sends every copy, so a reset can never overtake
//!   an older sync. The watcher queues its copy, and the reset its DELETE,
//!   under `achievement_watcher::request_lock`, so the server sees them in
//!   official order.
//! - Each job carries the account it was queued for; a job for an account
//!   that is no longer signed in is dropped.
//! - The server's answers are dropped: they must never reach the watcher's
//!   reconcile, which would bring reset unlocks back.
//! - The same unlocks aren't sent twice to one server for one account
//!   (remembered only after a 2xx, in memory).
//!
//! Nothing is queued without a server; nothing is sent unless the server
//! offers the feature ([`super::offers`], after the first probe), or in test
//! mode.

use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use hydra_db::{Db, keys};
use serde_json::{Value, json};

use super::router::{Target, with_target};
use crate::achievement_store::{self, StoredUnlock};
use crate::achievement_watcher::{fingerprint, sync_payload};
use crate::api::{ApiError, AuthContext, HydraApi, Options};

pub const FEATURE: &str = "achievements";
pub const LINKS_FEATURE: &str = "achievements-combined";
const PATH: &str = "/profile/games/achievements";
const LINKS_PATH: &str = "/profile/game-links";
const TIMEOUT: Duration = Duration::from_secs(10);

/// A copy for the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// The watcher's sync of one game.
    Sync {
        context: AuthContext,
        game_key: String,
        remote_id: String,
        shop: String,
        object_id: String,
        unlocks: Vec<StoredUnlock>,
    },
    /// An achievement reset; the server also deletes the game's souvenirs
    /// when asked.
    Reset {
        context: AuthContext,
        /// The saved reset ([`RESETS_SUBLEVEL`]) this job sends.
        key: String,
        stamp: i64,
        game_key: String,
        remote_id: String,
        remove_souvenirs: bool,
    },
    /// Steam's unlocks (in the memory store) of these app ids.
    Steam {
        context: AuthContext,
        app_ids: Vec<String>,
    },
    /// Epic's unlocks, by object id, named by their `externalId` (as v4
    /// sent them; the server's combined view looks them up that way).
    Epic {
        context: AuthContext,
        games: Vec<(String, Vec<StoredUnlock>)>,
    },
    /// The library's Steam/Epic rows that have a canonical id.
    GameLinks {
        context: AuthContext,
        links: Vec<Value>,
    },
}

impl Job {
    fn context(&self) -> &AuthContext {
        match self {
            Job::Sync { context, .. }
            | Job::Reset { context, .. }
            | Job::Steam { context, .. }
            | Job::Epic { context, .. }
            | Job::GameLinks { context, .. } => context,
        }
    }

    fn feature(&self) -> &'static str {
        match self {
            Job::GameLinks { .. } => LINKS_FEATURE,
            _ => FEATURE,
        }
    }
}

static QUEUE: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
/// What a server acknowledged, by server, account and game key (or
/// `links`): the fingerprint of what was sent.
static SENT: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
/// Resets not yet acknowledged by the server, saved by server, account and
/// game key (`{url, userId, gameKey, remoteId, removeSouvenirs, stamp}`):
/// sent again after a restart or a reconnection, and until the server has
/// one, the game's server unlocks aren't read back (they would bring the
/// reset unlocks back) and its souvenirs wait.
pub const RESETS_SUBLEVEL: &str = "self-hosted-achievement-resets";
/// Epic's unlocks between the snapshot and the library merge.
type EpicGames = Vec<(String, Vec<StoredUnlock>)>;
static EPIC: Mutex<Option<(AuthContext, EpicGames)>> = Mutex::new(None);

/// Starts the worker (once, at startup); without it nothing is queued.
pub fn install(api: Arc<HydraApi>) {
    if QUEUE.get().is_some() {
        return;
    }
    let (sender, receiver) = mpsc::channel::<Job>();
    let spawned = std::thread::Builder::new()
        .name("self-hosted-achievements".into())
        .spawn(move || {
            retry_resets(&api);
            for job in receiver {
                crate::api_gate::with_priority(crate::api_gate::Priority::Background, || {
                    send(&api, &job)
                });
            }
        });
    if spawned.is_ok() {
        let _ = QUEUE.set(Mutex::new(sender));
    }
}

fn queue(job: Job) {
    if !super::is_enabled() {
        return;
    }
    if let Some(queue) = QUEUE.get()
        && let Ok(sender) = queue.lock()
    {
        let _ = sender.send(job);
    }
}

/// The watcher's sync of a pending record (`gameKey`, `remoteId`, `shop`,
/// `objectId`), queued under its request lock.
pub fn sync(context: &AuthContext, record: &Value, unlocks: &[StoredUnlock]) {
    let text = |key: &str| {
        record
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let remote_id = text("remoteId");
    if remote_id.is_empty() || !super::is_enabled() {
        return;
    }
    queue(Job::Sync {
        context: context.clone(),
        game_key: text("gameKey"),
        remote_id,
        shop: text("shop"),
        object_id: text("objectId"),
        unlocks: unlocks.to_vec(),
    });
}

/// A reset official accepted (saved, then queued under the watcher's
/// request lock).
pub fn reset(api: &HydraApi, game_key: &str, remote_id: &str, remove_souvenirs: bool) {
    let (Some(context), Some(url)) = (api.auth_context(), super::url()) else {
        return;
    };
    if remote_id.is_empty() {
        return;
    }
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    let stamp = chrono::Utc::now().timestamp_millis() * 1000
        + NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) % 1000;
    let key = reset_key(&url, &context.user_id, game_key);
    let record = json!({
        "url": url,
        "userId": context.user_id,
        "gameKey": game_key,
        "remoteId": remote_id,
        "removeSouvenirs": remove_souvenirs,
        "stamp": stamp,
    });
    if let Err(error) = api.db().put_in(RESETS_SUBLEVEL, &key, &record) {
        log::warn!(target: "achievements", "self-hosted: reset {game_key}: {error}");
    }
    queue(Job::Reset {
        context,
        key,
        stamp,
        game_key: game_key.to_string(),
        remote_id: remote_id.to_string(),
        remove_souvenirs,
    });
}

/// Queues the saved resets of this server and account again (the worker's
/// start, a new server, the feature back).
pub fn retry_resets(api: &HydraApi) {
    for job in saved_resets(api) {
        queue(job);
    }
}

/// The saved resets of this server and account, as jobs.
pub fn saved_resets(api: &HydraApi) -> Vec<Job> {
    let (Some(context), Some(url)) = (api.auth_context(), super::url()) else {
        return Vec::new();
    };
    let prefix = reset_key(&url, &context.user_id, "");
    let saved = api
        .db()
        .entries_with_prefix::<Value>(RESETS_SUBLEVEL, &prefix)
        .unwrap_or_default();
    saved
        .into_iter()
        .map(|(key, record)| {
            let text = |name: &str| {
                record
                    .get(name)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            Job::Reset {
                context: context.clone(),
                key,
                stamp: record.get("stamp").and_then(Value::as_i64).unwrap_or(0),
                game_key: text("gameKey"),
                remote_id: text("remoteId"),
                remove_souvenirs: record
                    .get("removeSouvenirs")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            }
        })
        .collect()
}

/// Steam's unlocks of `app_ids`, after a Steam sync merged the library.
/// The memory store also holds the watcher's local unlocks of those games,
/// so nothing goes while the watcher's own uploads are off (its dev
/// switches).
pub fn steam(context: Option<AuthContext>, app_ids: Vec<String>) {
    let Some(context) = context else { return };
    if app_ids.is_empty() || watcher_sync_disabled() {
        return;
    }
    queue(Job::Steam { context, app_ids });
}

/// Keeps an Epic sync's unlocks until its library merge
/// ([`flush_epic`]); a later stash replaces it.
pub fn stash_epic(context: &AuthContext, games: Vec<(String, Vec<StoredUnlock>)>) {
    if !super::is_enabled() {
        return;
    }
    if let Ok(mut stash) = EPIC.lock() {
        *stash = Some((context.clone(), games));
    }
}

/// Queues the stashed Epic unlocks of `context`, once its merge is done
/// (they need the games' remote ids).
pub fn flush_epic(context: &AuthContext) {
    let stashed = EPIC.lock().ok().and_then(|mut stash| stash.take());
    match stashed {
        Some((stashed, games)) if &stashed == context && !games.is_empty() => queue(Job::Epic {
            context: stashed,
            games,
        }),
        _ => {}
    }
}

/// The library's game links, after a merge of `remote_games` (official
/// `/profile/games` rows).
pub fn game_links(context: Option<&AuthContext>, remote_games: &[Value]) {
    let Some(context) = context else { return };
    if !super::is_enabled() || crate::library_sync::dry_run() {
        return;
    }
    queue(Job::GameLinks {
        context: context.clone(),
        links: links_of(remote_games),
    });
}

/// `{shop, objectId, canonicalId}` of each Steam or Epic row that has a
/// canonical id.
pub fn links_of(remote_games: &[Value]) -> Vec<Value> {
    remote_games
        .iter()
        .filter_map(|game| {
            let shop = game.get("shop").and_then(Value::as_str)?;
            if shop != "steam" && shop != "epic" {
                return None;
            }
            let object_id = match game.get("objectId")? {
                Value::String(id) if !id.is_empty() => id.clone(),
                Value::Number(id) => id.to_string(),
                _ => return None,
            };
            let canonical = game
                .get("canonicalId")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())?;
            Some(json!({ "shop": shop, "objectId": object_id, "canonicalId": canonical }))
        })
        .collect()
}

/// The watcher's dev switches that stop its uploads (`Config::detect`).
fn watcher_sync_disabled() -> bool {
    std::env::var_os("HYDRA_DEV_NO_ACHIEVEMENT_SYNC").is_some()
        || std::env::var_os("HYDRA_DEV_ACHIEVEMENT_ROOT").is_some()
}

fn reset_key(url: &str, user_id: &str, game_key: &str) -> String {
    format!("{url}|{user_id}|{game_key}")
}

/// A reset of the game is on its way to this server.
pub fn reset_pending(db: &Db, user_id: &str, game_key: &str) -> bool {
    super::url().is_some_and(|url| {
        db.get_in::<Value>(RESETS_SUBLEVEL, &reset_key(&url, user_id, game_key))
            .is_some()
    })
}

/// The saved reset `key` is still the one with `stamp`.
fn is_saved(db: &Db, key: &str, stamp: i64) -> bool {
    db.get_in::<Value>(RESETS_SUBLEVEL, key)
        .is_some_and(|record| record.get("stamp").and_then(Value::as_i64) == Some(stamp))
}

fn sent() -> &'static Mutex<HashMap<String, String>> {
    SENT.get_or_init(Mutex::default)
}

fn sent_key(context: &AuthContext, key: &str) -> Option<String> {
    Some(format!("{}|{}|{key}", super::url()?, context.user_id))
}

fn already_sent(key: &str, fingerprint: &str) -> bool {
    sent()
        .lock()
        .map(|sent| sent.get(key).is_some_and(|f| f == fingerprint))
        .unwrap_or(false)
}

fn remember(key: String, fingerprint: String) {
    if let Ok(mut sent) = sent().lock() {
        sent.insert(key, fingerprint);
    }
}

fn forget_game(context: &AuthContext, game_key: &str) {
    let Some(key) = sent_key(context, game_key) else {
        return;
    };
    if let Ok(mut sent) = sent().lock() {
        sent.remove(&key);
    }
}

fn options() -> Options {
    Options {
        needs_auth: true,
        timeout: Some(TIMEOUT),
    }
}

/// The server's copy of a sync: official's body plus the game's keys.
pub fn body(
    remote_id: &str,
    unlocks: &[StoredUnlock],
    shop: &str,
    object_id: &str,
    steam_import: Option<bool>,
) -> Value {
    let mut body = sync_payload(remote_id, unlocks);
    body["objectId"] = json!(object_id);
    body["shop"] = json!(shop);
    if let Some(import) = steam_import {
        body["hasActiveSteamImport"] = json!(import);
    }
    body
}

fn steam_import(api: &HydraApi, game_key: &str) -> bool {
    api.db()
        .get_in::<Value>(keys::GAMES, game_key)
        .and_then(|game| game.get("hasActiveSteamImport").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn remote_id(api: &HydraApi, game_key: &str) -> Option<String> {
    api.db()
        .get_in::<Value>(keys::GAMES, game_key)
        .and_then(|game| {
            game.get("remoteId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|id| !id.is_empty())
}

fn put(api: &HydraApi, path: &str, body: &Value) -> Result<(), ApiError> {
    with_target(Target::SelfHosted, || api.put(path, body, options())).map(|_| ())
}

/// One game's copy, unless the server already has it. `Err` on a network
/// error (the server is likely down).
fn put_game(
    api: &HydraApi,
    context: &AuthContext,
    game_key: &str,
    body: Value,
    print: String,
) -> Result<(), ()> {
    let Some(key) = sent_key(context, game_key) else {
        return Ok(());
    };
    if already_sent(&key, &print) {
        return Ok(());
    }
    match put(api, PATH, &body) {
        Ok(()) => {
            remember(key, print);
            Ok(())
        }
        Err(error) => {
            log::warn!(target: "achievements", "self-hosted: mirror {game_key}: {error}");
            match error {
                ApiError::Network(_) => Err(()),
                _ => Ok(()),
            }
        }
    }
}

/// Sends `job` on this thread (the worker's).
pub fn send(api: &HydraApi, job: &Job) {
    super::wait_for_first_probe();
    if !super::offers(job.feature()) || api.auth_context().as_ref() != Some(job.context()) {
        return;
    }
    if crate::test_mode::skip("self-hosted achievement mirror") {
        return;
    }
    match job {
        Job::Sync {
            context,
            game_key,
            remote_id,
            shop,
            object_id,
            unlocks,
        } => {
            let import = steam_import(api, game_key);
            let body = body(remote_id, unlocks, shop, object_id, Some(import));
            let _ = put_game(
                api,
                context,
                game_key,
                body,
                fingerprint(remote_id, unlocks),
            );
        }
        Job::Reset {
            context,
            key,
            stamp,
            game_key,
            remote_id,
            remove_souvenirs,
        } => {
            // sent already (a retry queued twice), or replaced by a newer
            // reset of the game; or saved for another server
            let db = api.db();
            if !is_saved(db, key, *stamp)
                || !super::url().is_some_and(|url| key.starts_with(&format!("{url}|")))
            {
                return;
            }
            // the game's keys find the souvenirs the server holds without
            // its remote id, even once its achievement row is gone
            let (shop, object_id) = game_key.split_once(':').unwrap_or((game_key, ""));
            let path = format!(
                "{PATH}/{remote_id}?removeSouvenirs={remove_souvenirs}&shop={}&objectId={}",
                crate::screenshots::feed::encode_component(shop),
                crate::screenshots::feed::encode_component(object_id)
            );
            let result = with_target(Target::SelfHosted, || api.delete(&path, options()));
            // a rejection won't change on a retry (the server answers a
            // game it doesn't have with a success)
            let done = match &result {
                Ok(_) => true,
                Err(ApiError::Status { status, .. }) => {
                    (400..500).contains(status) && ![401, 408, 429].contains(status)
                }
                Err(_) => false,
            };
            if let Err(error) = &result {
                log::warn!(target: "achievements", "self-hosted: reset {game_key}: {error}");
            }
            if done {
                forget_game(context, game_key);
                if is_saved(db, key, *stamp) {
                    let _ = db.delete_in(RESETS_SUBLEVEL, key);
                }
            }
        }
        Job::Steam { context, app_ids } => {
            for app in app_ids {
                // the account changed mid-batch
                if api.auth_context().as_ref() != Some(context) {
                    break;
                }
                let game_key = keys::game("steam", app);
                let unlocks = achievement_store::memory().unlocked("steam", app);
                let Some(remote_id) = remote_id(api, &game_key) else {
                    continue;
                };
                if unlocks.is_empty() {
                    continue;
                }
                let import = steam_import(api, &game_key);
                let body = body(&remote_id, &unlocks, "steam", app, Some(import));
                let print = fingerprint(&remote_id, &unlocks);
                if put_game(api, context, &game_key, body, print).is_err() {
                    break;
                }
            }
        }
        Job::Epic { context, games } => {
            for (object_id, unlocks) in games {
                // the account changed mid-batch
                if api.auth_context().as_ref() != Some(context) {
                    break;
                }
                let game_key = keys::game("epic", object_id);
                let Some(remote_id) = remote_id(api, &game_key) else {
                    continue;
                };
                if unlocks.is_empty() {
                    continue;
                }
                // the server keeps its stored Steam-import flag
                let body = body(&remote_id, unlocks, "epic", object_id, None);
                let print = fingerprint(&remote_id, unlocks);
                if put_game(api, context, &game_key, body, print).is_err() {
                    break;
                }
            }
        }
        Job::GameLinks { context, links } => {
            let Some(key) = sent_key(context, "links") else {
                return;
            };
            let print = Value::Array(links.clone()).to_string();
            if already_sent(&key, &print) {
                return;
            }
            match put(api, LINKS_PATH, &Value::Array(links.clone())) {
                Ok(()) => remember(key, print),
                Err(error) => {
                    log::warn!(target: "achievements", "self-hosted: game links: {error}")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{State, test_server, with_test_state};

    fn unlock(name: &str, at: i64) -> StoredUnlock {
        StoredUnlock::new(name, at)
    }

    fn sync_job(api: &HydraApi, unlocks: Vec<StoredUnlock>) -> Job {
        Job::Sync {
            context: api.auth_context().unwrap(),
            game_key: keys::game("steam", "10"),
            remote_id: "R1".into(),
            shop: "steam".into(),
            object_id: "10".into(),
            unlocks,
        }
    }

    #[test]
    fn the_servers_copy_adds_the_games_keys_to_officials_body() {
        let unlocks = vec![unlock("A", 1)];
        let official = sync_payload("R1", &unlocks);
        let copy = body("R1", &unlocks, "steam", "10", Some(true));
        assert_eq!(copy["achievements"], official["achievements"]);
        assert_eq!(copy["id"], "R1");
        assert_eq!(copy["objectId"], "10");
        assert_eq!(copy["shop"], "steam");
        assert_eq!(copy["hasActiveSteamImport"], true);
        // official's body is untouched
        let keys: Vec<&String> = official.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["achievements", "id"]);
        assert!(
            body("R1", &unlocks, "epic", "e", None)
                .get("hasActiveSteamImport")
                .is_none()
        );
    }

    #[test]
    fn a_sync_reaches_only_a_server_that_offers_achievements_and_only_once() {
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let failing = fail.clone();
        let (base, log) = test_server::serve_requests(move |_| {
            if failing.load(std::sync::atomic::Ordering::SeqCst) {
                (500, "{}".into())
            } else {
                (200, "{}".into())
            }
        });
        let api = HydraApi::for_tests(&base, "u1");
        let _ = api.db().put_in(
            keys::GAMES,
            &keys::game("steam", "10"),
            &json!({"hasActiveSteamImport": true}),
        );
        let job = sync_job(&api, vec![unlock("A", 1)]);
        // no server, or one without the feature: nothing
        with_test_state(State::default(), || send(&api, &job));
        with_test_state(test_server::server_state(&base, &[]), || send(&api, &job));
        assert!(test_server::requests(&log).is_empty());
        // another account: nothing
        let other = HydraApi::for_tests(&base, "u2");
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            send(&other, &job)
        });
        assert!(test_server::requests(&log).is_empty());
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            fail.store(true, std::sync::atomic::Ordering::SeqCst);
            send(&api, &job);
            // a failed copy goes again
            fail.store(false, std::sync::atomic::Ordering::SeqCst);
            send(&api, &job);
            // an acknowledged one doesn't
            send(&api, &job);
        });
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].method, "PUT");
        assert_eq!(sent[1].path, PATH);
        assert_eq!(sent[1].body["shop"], "steam");
        assert_eq!(sent[1].body["objectId"], "10");
        assert_eq!(sent[1].body["hasActiveSteamImport"], true);
        assert_eq!(sent[1].body["achievements"][0]["name"], "A");
    }

    /// The saved reset of `game_key`, as the worker would get it.
    fn saved_reset(api: &HydraApi, game_key: &str) -> Job {
        saved_resets(api)
            .into_iter()
            .find(|job| matches!(job, Job::Reset { game_key: g, .. } if g == game_key))
            .expect("saved")
    }

    #[test]
    fn a_reset_reaches_the_server_and_the_same_unlocks_go_again_after_it() {
        let (base, log) = test_server::serve_requests(|_| (200, "{}".into()));
        let api = HydraApi::for_tests(&base, "u1");
        let job = sync_job(&api, vec![unlock("A", 1)]);
        let game = keys::game("steam", "10");
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            send(&api, &job);
            // saved (the worker isn't running here): its game's server
            // unlocks aren't read back until the server has it
            super::reset(&api, &game, "R1", false);
            assert!(reset_pending(api.db(), "u1", &game));
            let reset = saved_reset(&api, &game);
            send(&api, &reset);
            assert!(!reset_pending(api.db(), "u1", &game));
            // a retry queued twice is sent once
            send(&api, &reset);
            send(&api, &job);
        });
        let sent: Vec<(String, String)> = test_server::requests(&log)
            .into_iter()
            .map(|r| (r.method, r.path))
            .collect();
        assert_eq!(
            sent,
            [
                ("PUT".to_string(), PATH.to_string()),
                (
                    "DELETE".into(),
                    format!("{PATH}/R1?removeSouvenirs=false&shop=steam&objectId=10")
                ),
                ("PUT".into(), PATH.into()),
            ]
        );
    }

    #[test]
    fn a_reset_the_server_did_not_get_stays_saved_until_it_does() {
        use std::sync::atomic::{AtomicU16, Ordering};
        let status = Arc::new(AtomicU16::new(500));
        let answer = status.clone();
        let (base, log) =
            test_server::serve_requests(move |_| (answer.load(Ordering::SeqCst), "{}".into()));
        let api = HydraApi::for_tests(&base, "u-reset");
        let game = keys::game("steam", "11");
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            super::reset(&api, &game, "R2", true);
            let reset = saved_reset(&api, &game);
            send(&api, &reset);
            assert!(reset_pending(api.db(), "u-reset", &game));
            // a newer reset of the game replaces it: the old job is dropped
            super::reset(&api, &game, "R2", true);
            send(&api, &reset);
            status.store(200, Ordering::SeqCst);
            send(&api, &saved_reset(&api, &game));
            assert!(!reset_pending(api.db(), "u-reset", &game));
            // a rejection isn't retried either
            status.store(400, Ordering::SeqCst);
            super::reset(&api, &game, "R2", true);
            send(&api, &saved_reset(&api, &game));
            assert!(!reset_pending(api.db(), "u-reset", &game));
        });
        let deletes = test_server::requests(&log)
            .into_iter()
            .filter(|r| r.method == "DELETE")
            .count();
        assert_eq!(deletes, 3);
    }

    #[test]
    fn steam_and_epic_copies_need_a_remote_id_and_unlocks_and_stop_on_a_network_error() {
        let (base, log) = test_server::serve_requests(|_| (200, "{}".into()));
        let api = HydraApi::for_tests(&base, "u1");
        let _ = api.db().put_in(
            keys::GAMES,
            &keys::game("epic", "e1"),
            &json!({"remoteId": "RE"}),
        );
        let context = api.auth_context().unwrap();
        let job = Job::Epic {
            context: context.clone(),
            games: vec![
                ("e1".into(), vec![unlock("ext_1", 5)]),
                // no record, so no remote id
                ("e2".into(), vec![unlock("ext_2", 5)]),
            ],
        };
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            send(&api, &job)
        });
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].body["id"], "RE");
        assert_eq!(sent[0].body["shop"], "epic");
        assert_eq!(sent[0].body["achievements"][0]["name"], "ext_1");
        assert!(sent[0].body.get("hasActiveSteamImport").is_none());

        // a dead server: the first game fails, the rest aren't tried
        let dead = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        for id in ["s1", "s2"] {
            let _ = dead.db().put_in(
                keys::GAMES,
                &keys::game("epic", id),
                &json!({"remoteId": id}),
            );
        }
        let job = Job::Epic {
            context: dead.auth_context().unwrap(),
            games: vec![
                ("s1".into(), vec![unlock("x", 1)]),
                ("s2".into(), vec![unlock("y", 1)]),
            ],
        };
        let started = std::time::Instant::now();
        with_test_state(
            test_server::server_state("http://127.0.0.1:9", &[FEATURE]),
            || send(&dead, &job),
        );
        assert!(started.elapsed() < TIMEOUT);
    }

    #[test]
    fn epic_unlocks_wait_for_their_own_accounts_merge() {
        let url = "https://cloud.example.com";
        with_test_state(test_server::server_state(url, &[FEATURE]), || {
            let a = AuthContext {
                environment: "e".into(),
                user_id: "a".into(),
            };
            let b = AuthContext {
                environment: "e".into(),
                user_id: "b".into(),
            };
            stash_epic(&a, vec![("e1".into(), vec![unlock("x", 1)])]);
            // another account's merge takes nothing (and drops the stash)
            flush_epic(&b);
            assert!(EPIC.lock().unwrap().is_none());
        });
    }

    #[test]
    fn game_links_keep_steam_and_epic_rows_with_a_canonical_id() {
        let rows = vec![
            json!({"shop": "steam", "objectId": "10", "canonicalId": "c1"}),
            json!({"shop": "epic", "objectId": "e", "canonicalId": "c1"}),
            json!({"shop": "steam", "objectId": 20, "canonicalId": "c2"}),
            json!({"shop": "custom", "objectId": "x", "canonicalId": "c3"}),
            json!({"shop": "steam", "objectId": "30", "canonicalId": ""}),
            json!({"shop": "steam", "objectId": "40", "canonicalId": null}),
            json!({"shop": "steam", "canonicalId": "c4"}),
        ];
        assert_eq!(
            links_of(&rows),
            vec![
                json!({"shop": "steam", "objectId": "10", "canonicalId": "c1"}),
                json!({"shop": "epic", "objectId": "e", "canonicalId": "c1"}),
                json!({"shop": "steam", "objectId": "20", "canonicalId": "c2"}),
            ]
        );
    }

    #[test]
    fn game_links_need_the_combined_feature_and_go_once() {
        let (base, log) = test_server::serve_requests(|_| (200, "[]".into()));
        let api = HydraApi::for_tests(&base, "u1");
        let job = Job::GameLinks {
            context: api.auth_context().unwrap(),
            links: links_of(&[json!({"shop": "steam", "objectId": "10", "canonicalId": "c"})]),
        };
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            send(&api, &job)
        });
        assert!(test_server::requests(&log).is_empty());
        with_test_state(test_server::server_state(&base, &[LINKS_FEATURE]), || {
            send(&api, &job);
            send(&api, &job);
        });
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].path, LINKS_PATH);
        assert_eq!(sent[0].body[0]["canonicalId"], "c");
    }
}
