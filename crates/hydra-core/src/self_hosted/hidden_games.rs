//! Fork: the self-hosted server's list of hidden games
//! (`/profile/hidden-games`, capability `hidden-games`), a port of v4's
//! `self-hosted-hidden-games*.ts`.
//!
//! Official Hydra keeps a game's visibility (`hide` / `conceal`); the server
//! keeps the list of games hidden in either way, so its other features
//! (souvenirs, playtime, achievements shown to other members) leave them
//! out.
//!
//! - [`mirror`]: a visibility change the user makes goes to the server too.
//! - [`after_fetch`], after every library merge, on a thread of its own:
//!   - once per account and device, the migration: v4's own hides (on the
//!     server's list and taken off the official profile, so on no official
//!     row) are made on official Hydra. Until it is done [`HoldBack`] keeps
//!     the listed games out of the library upload, which would add them
//!     back visible;
//!   - then the server's list follows the official rows. A game is only
//!     taken off the list when every official row for it says, explicitly,
//!     that it is neither concealed nor hidden.
//!
//! Every call needs a server that offers the feature ([`super::offers`]);
//! test mode and dry runs send nothing.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use hydra_db::{Db, keys};
use serde_json::{Map, Value, json};

use crate::api::{HydraApi, Options};
use crate::library_actions::{self, Visibility};

type Obj = Map<String, Value>;

pub const FEATURE: &str = "hidden-games";
const PATH: &str = "/profile/hidden-games";
/// v4's marker (`levelKeys.selfHostedHiddenGamesMigration`), per user id;
/// the v5 import copies it.
pub const MIGRATION_SUBLEVEL: &str = "self-hosted-hidden-games-migration";
/// The games an account's migration started and hasn't finished (key to
/// the runs that tried it), by user id.
const PENDING_SUBLEVEL: &str = "self-hosted-hidden-games-migration-pending";
/// Runs that try one game before the migration gives up on it.
const MAX_ATTEMPTS: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(10);
/// The reconcile's requests (background, after every merge).
const RECONCILE_TIMEOUT: Duration = Duration::from_secs(5);

thread_local! {
    /// The migration's own visibility changes aren't mirrored: they come
    /// from the server's list.
    static UNMIRRORED: Cell<bool> = const { Cell::new(false) };
}

/// The app's API and database, for the reconcile's own thread (installed
/// at startup; without them nothing is reconciled, as in tests).
static APP: OnceLock<(Arc<HydraApi>, Arc<Db>)> = OnceLock::new();
static RECONCILING: AtomicBool = AtomicBool::new(false);

pub fn install(api: Arc<HydraApi>, db: Arc<Db>) {
    let _ = APP.set((api, db));
}

fn encode(value: &str) -> String {
    ::url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn writes_blocked(what: &str) -> bool {
    crate::library_sync::dry_run() || crate::test_mode::skip(what)
}

fn post(api: &HydraApi, shop: &str, object_id: &str, timeout: Duration) -> Result<(), String> {
    let options = Options {
        needs_auth: true,
        timeout: Some(timeout),
    };
    api.post(
        PATH,
        &json!({ "shop": shop, "objectId": object_id }),
        options,
    )
    .map(drop)
    .map_err(|error| error.to_string())
}

fn delete(api: &HydraApi, shop: &str, object_id: &str, timeout: Duration) -> Result<(), String> {
    let options = Options {
        needs_auth: true,
        timeout: Some(timeout),
    };
    let path = format!(
        "{PATH}?shop={}&objectId={}",
        encode(shop),
        encode(object_id)
    );
    api.delete(&path, options)
        .map(drop)
        .map_err(|error| error.to_string())
}

/// After `set_visibility` saved a change: the server's list follows it
/// (blocking, at most [`TIMEOUT`]; errors are logged). Custom games and the
/// migration's own changes aren't mirrored.
pub fn mirror(api: &HydraApi, shop: &str, object_id: &str, hidden: bool, concealed: bool) {
    if shop == "custom" || UNMIRRORED.with(Cell::get) || !super::offers(FEATURE) {
        return;
    }
    if writes_blocked("self-hosted hidden games mirror") {
        return;
    }
    let result = if hidden || concealed {
        post(api, shop, object_id, TIMEOUT)
    } else {
        delete(api, shop, object_id, TIMEOUT)
    };
    if let Err(error) = result {
        log::error!("self-hosted: couldn't update the server's hidden games: {error}");
    }
}

/// The signed-in account (the token's, not the stored user, which a
/// sign-in fetches only later).
fn account(api: &HydraApi) -> Option<String> {
    api.auth_context()
        .map(|context| context.user_id)
        .filter(|id| !id.is_empty())
}

fn migrated(db: &Db, user_id: &str) -> bool {
    db.get_in::<bool>(MIGRATION_SUBLEVEL, user_id) == Some(true)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn text<'a>(object: &'a Obj, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

fn key_of(game: &Obj) -> Option<String> {
    Some(library_actions::game_key(
        text(game, "shop")?,
        text(game, "objectId")?,
    ))
}

/// Which games the library upload holds back while this account's
/// migration is pending: those on the server's list (a v4 hide is listed
/// and off the official profile; the batch would add it back visible).
/// While the list can't be read, every one (a sign-in clears the local
/// flags, so they can't tell); the next upload after the server answers
/// sends them. Nothing without a server, or with one that answered without
/// the feature.
pub struct HoldBack {
    pending: bool,
    /// The server's list (`None`: unknown).
    listed: Option<BTreeSet<String>>,
}

impl HoldBack {
    /// Reads the server's list while the migration is pending (worker
    /// threads: waits for the first probe, then at most [`TIMEOUT`]).
    pub fn read(db: &Db, api: &HydraApi) -> HoldBack {
        let pending = super::is_enabled() && account(api).is_some_and(|id| !migrated(db, &id));
        if !pending {
            return HoldBack::none();
        }
        if super::offers_after_probe(FEATURE) {
            let listed = server_list(api, TIMEOUT).map(|list| {
                list.iter()
                    .map(|(shop, object_id)| library_actions::game_key(shop, object_id))
                    .collect()
            });
            HoldBack { pending, listed }
        } else if super::has_capabilities() {
            // the server answered without the feature: nothing to migrate
            HoldBack::none()
        } else {
            // no answer yet
            HoldBack {
                pending,
                listed: None,
            }
        }
    }

    fn none() -> HoldBack {
        HoldBack {
            pending: false,
            listed: None,
        }
    }

    pub fn holds(&self, game: &Obj) -> bool {
        if !self.pending {
            return false;
        }
        match &self.listed {
            Some(listed) => key_of(game).is_some_and(|key| listed.contains(&key)),
            None => true,
        }
    }

    /// `candidates` without the games held back.
    pub fn filter(&self, candidates: Vec<(String, Obj)>) -> Vec<(String, Obj)> {
        candidates
            .into_iter()
            .filter(|(_, game)| !self.holds(game))
            .collect()
    }
}

/// The server's list (`None` on any error, which changes nothing).
fn server_list(api: &HydraApi, timeout: Duration) -> Option<Vec<(String, String)>> {
    let options = Options {
        needs_auth: true,
        timeout: Some(timeout),
    };
    match api.get(PATH, &[], options) {
        Ok(Value::Array(rows)) => Some(
            rows.iter()
                .filter_map(|row| {
                    Some((
                        row.get("shop")?.as_str()?.to_string(),
                        row.get("objectId")?.as_str()?.to_string(),
                    ))
                })
                .collect(),
        ),
        Ok(other) => {
            log::warn!("self-hosted: unexpected hidden games answer: {other}");
            None
        }
        Err(error) => {
            log::warn!("self-hosted: couldn't read the server's hidden games: {error}");
            None
        }
    }
}

/// The flags the migration sets on official Hydra for one local game
/// (`None`: not one it touches): the ones set on this device, else both,
/// as v4's migration did (a sign-in clears them).
fn migration_flags(game: &Obj) -> Option<(bool, bool)> {
    let shop = text(game, "shop").unwrap_or_default();
    if truthy(game.get("isDeleted"))
        || shop.is_empty()
        || shop == "custom"
        || text(game, "source") == Some("epic")
    {
        return None;
    }
    let concealed = truthy(game.get("isConcealed"));
    let hidden = truthy(game.get("isHiddenFromOthers"));
    Some(if concealed || hidden {
        (hidden, concealed)
    } else {
        (true, true)
    })
}

/// The games to migrate now: v4's hides (on the server's list, on no
/// official row: a game hidden from a v5 client is on both, and left to
/// the reconcile), plus the ones an earlier run started.
fn migration_keys(
    listed: &BTreeSet<String>,
    official: &BTreeSet<String>,
    started: &BTreeMap<String, u32>,
) -> BTreeSet<String> {
    listed
        .difference(official)
        .chain(started.keys())
        .cloned()
        .collect()
}

/// v4's hides are made on official Hydra, once per account on this
/// device: each game is recorded before its first request and dropped
/// when its flags are set (or after [`MAX_ATTEMPTS`] runs), so one that
/// was added but not hidden yet is finished next time. The marker is set
/// when none is left. True once migrated. `official`: the keys of every
/// official row (the library, the hidden games). Worker threads.
fn migrate(db: &Db, api: &HydraApi, user: &str, official: &BTreeSet<String>) -> bool {
    if migrated(db, user) {
        return true;
    }
    if writes_blocked("self-hosted hidden games migration") {
        return false;
    }
    let Some(listed) = server_list(api, TIMEOUT) else {
        return false;
    };
    let listed: BTreeSet<String> = listed
        .iter()
        .map(|(shop, object_id)| library_actions::game_key(shop, object_id))
        .collect();
    let mut started: BTreeMap<String, u32> = db.get_in(PENDING_SUBLEVEL, user).unwrap_or_default();
    let save = |started: &BTreeMap<String, u32>| {
        let result = if started.is_empty() {
            db.delete_in(PENDING_SUBLEVEL, user)
        } else {
            db.put_in(PENDING_SUBLEVEL, user, started)
        };
        result.map_err(|error| {
            log::error!("self-hosted: couldn't save the hidden games migration: {error}");
        })
    };
    let mut moved = 0usize;
    for key in migration_keys(&listed, official, &started) {
        if account(api).as_deref() != Some(user) {
            return false;
        }
        let game = db.get_in::<Obj>(keys::GAMES, &key);
        let target = game.as_ref().and_then(|game| {
            let flags = migration_flags(game)?;
            Some((
                text(game, "shop")?.to_string(),
                text(game, "objectId")?.to_string(),
                flags,
            ))
        });
        let Some((shop, object_id, (hidden, concealed))) = target else {
            // not in this library (or not a game it hides): nothing to do
            started.remove(&key);
            continue;
        };
        let attempts = started.get(&key).copied().unwrap_or(0) + 1;
        started.insert(key.clone(), attempts);
        if save(&started).is_err() {
            return false;
        }
        let set = |field, value| {
            UNMIRRORED.with(|flag| flag.set(true));
            let result = library_actions::set_visibility(db, api, &shop, &object_id, field, value);
            UNMIRRORED.with(|flag| flag.set(false));
            result
        };
        // only what is set: the game isn't on the profile, so the first
        // call adds it (`create_game`), then sets the flag. Conceal first,
        // as v4.
        let mut result = Ok((false, false));
        if concealed {
            result = set(Visibility::Concealed, true);
        }
        if hidden && result.is_ok() {
            result = set(Visibility::HiddenFromOthers, true);
        }
        match result {
            Ok(_) => {
                moved += 1;
                started.remove(&key);
            }
            Err(error) if attempts >= MAX_ATTEMPTS => {
                log::error!(
                    "self-hosted: gave up migrating the hidden game {key} after {attempts} tries: {error}"
                );
                started.remove(&key);
            }
            Err(error) => {
                log::warn!(
                    "self-hosted: couldn't migrate the hidden game {key} (will retry): {error}"
                );
            }
        }
    }
    if save(&started).is_err() || !started.is_empty() {
        return false;
    }
    match db.put_in(MIGRATION_SUBLEVEL, user, &true) {
        Ok(()) => {
            log::info!("self-hosted: hidden games migrated ({moved} games)");
            true
        }
        Err(error) => {
            log::error!("self-hosted: couldn't save the hidden games marker: {error}");
            false
        }
    }
}

/// One official row's visibility as far as the reconcile can tell.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RowFlags {
    /// Some flag is true: the game is hidden.
    pub hidden: bool,
    /// Both flags are present and false: the game is shown.
    pub shown: bool,
}

impl RowFlags {
    fn of(row: &Value) -> RowFlags {
        let flag = |key: &str| row.get(key).and_then(Value::as_bool);
        let concealed = flag("isConcealed");
        let hidden = flag("isHiddenFromOthers");
        RowFlags {
            hidden: concealed == Some(true) || hidden == Some(true),
            shown: concealed == Some(false) && hidden == Some(false),
        }
    }
}

/// The official rows' visibility by game key (custom games left out). A
/// game is shown only if every row for it is shown.
pub fn summarize(rows: &[Value]) -> BTreeMap<String, RowFlags> {
    let mut by_key: BTreeMap<String, RowFlags> = BTreeMap::new();
    for row in rows {
        let (Some(shop), Some(object_id)) = (
            row.get("shop").and_then(Value::as_str),
            row.get("objectId").and_then(Value::as_str),
        ) else {
            continue;
        };
        if shop == "custom" {
            continue;
        }
        let flags = RowFlags::of(row);
        by_key
            .entry(library_actions::game_key(shop, object_id))
            .and_modify(|seen| {
                seen.hidden |= flags.hidden;
                seen.shown &= flags.shown;
            })
            .or_insert(flags);
    }
    by_key
}

/// What the reconcile sends: the games to add to the server's list and the
/// ones to take off it.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub hide: Vec<(String, String)>,
    pub unhide: Vec<(String, String)>,
}

/// `rows`: the official rows by key ([`summarize`]); `server`: the list.
/// `locally_hidden` says whether this device's record of a game is hidden
/// (such a game is never taken off the list). Entries for games the
/// profile doesn't have stay, as in v4.
pub fn plan(
    rows: &BTreeMap<String, RowFlags>,
    server: &[(String, String)],
    locally_hidden: &dyn Fn(&str) -> bool,
) -> Plan {
    let listed: BTreeSet<String> = server
        .iter()
        .map(|(shop, object_id)| library_actions::game_key(shop, object_id))
        .collect();
    let mut plan = Plan::default();
    for (key, flags) in rows {
        if flags.hidden
            && !listed.contains(key)
            && let Some((shop, object_id)) = key.split_once(':')
        {
            plan.hide.push((shop.to_string(), object_id.to_string()));
        }
    }
    for (shop, object_id) in server {
        let key = library_actions::game_key(shop, object_id);
        let shown = rows
            .get(&key)
            .is_some_and(|flags| flags.shown && !flags.hidden);
        if shown && !locally_hidden(&key) {
            plan.unhide.push((shop.clone(), object_id.clone()));
        }
    }
    plan
}

/// The library merge is done (`merge_with_remote_games`, with the official
/// rows it read): on a thread of its own, this account's migration runs,
/// then the server's list follows the rows. Never blocks the merge.
pub fn after_fetch(rows: &[Value]) {
    if !super::is_enabled() || writes_blocked("self-hosted hidden games reconcile") {
        return;
    }
    let Some((api, db)) = APP.get().cloned() else {
        return;
    };
    let Some(user) = account(&api) else {
        return;
    };
    if RECONCILING.swap(true, Ordering::SeqCst) {
        return;
    }
    let rows = summarize(rows);
    let spawned = std::thread::Builder::new()
        .name("self-hosted hidden games".into())
        .spawn(move || {
            struct Done;
            impl Drop for Done {
                fn drop(&mut self) {
                    RECONCILING.store(false, Ordering::SeqCst);
                }
            }
            let _done = Done;
            crate::api_gate::with_priority(crate::api_gate::Priority::Background, || {
                if !super::offers_after_probe(FEATURE) {
                    return;
                }
                let official: BTreeSet<String> = rows.keys().cloned().collect();
                if migrate(&db, &api, &user, &official) {
                    reconcile(&db, &api, &user, &rows)
                }
            });
        });
    if spawned.is_err() {
        RECONCILING.store(false, Ordering::SeqCst);
    }
}

fn reconcile(db: &Db, api: &HydraApi, user: &str, rows: &BTreeMap<String, RowFlags>) {
    let Some(server) = server_list(api, RECONCILE_TIMEOUT) else {
        return;
    };
    let locally_hidden = |key: &str| {
        db.get_in::<Obj>(keys::GAMES, key).is_some_and(|game| {
            truthy(game.get("isConcealed")) || truthy(game.get("isHiddenFromOthers"))
        })
    };
    let plan = plan(rows, &server, &locally_hidden);
    let still_signed_in = || account(api).as_deref() == Some(user);
    for (shop, object_id) in &plan.hide {
        if !still_signed_in() {
            return;
        }
        if let Err(error) = post(api, shop, object_id, RECONCILE_TIMEOUT) {
            log::warn!("self-hosted: hidden games reconcile stopped: {error}");
            return;
        }
    }
    for (shop, object_id) in &plan.unhide {
        if !still_signed_in() {
            return;
        }
        if let Err(error) = delete(api, shop, object_id, RECONCILE_TIMEOUT) {
            log::warn!("self-hosted: hidden games reconcile stopped: {error}");
            return;
        }
    }
    if !plan.hide.is_empty() || !plan.unhide.is_empty() {
        log::info!(
            "self-hosted: hidden games reconciled ({} added, {} removed)",
            plan.hide.len(),
            plan.unhide.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{State, test_server, with_test_state};

    fn rows(values: &[Value]) -> BTreeMap<String, RowFlags> {
        summarize(values)
    }

    fn pair(shop: &str, id: &str) -> (String, String) {
        (shop.to_string(), id.to_string())
    }

    fn never(_: &str) -> bool {
        false
    }

    #[test]
    fn the_plan_adds_games_the_profile_hides() {
        let rows = rows(&[
            json!({ "shop": "steam", "objectId": "1", "isConcealed": true, "isHiddenFromOthers": false }),
            json!({ "shop": "steam", "objectId": "2", "isConcealed": false, "isHiddenFromOthers": true }),
            json!({ "shop": "steam", "objectId": "3", "isConcealed": false, "isHiddenFromOthers": false }),
        ]);
        let plan = plan(&rows, &[pair("steam", "2")], &never);
        assert_eq!(plan.hide, [pair("steam", "1")]);
        assert!(plan.unhide.is_empty());
    }

    #[test]
    fn the_plan_removes_games_the_profile_shows() {
        let rows = rows(&[
            json!({ "shop": "steam", "objectId": "1", "isConcealed": false, "isHiddenFromOthers": false }),
        ]);
        let plan = plan(&rows, &[pair("steam", "1"), pair("steam", "9")], &never);
        assert_eq!(plan.unhide, [pair("steam", "1")]);
        // a game the profile doesn't have stays listed
        assert!(!plan.unhide.contains(&pair("steam", "9")));
    }

    #[test]
    fn missing_flags_never_take_a_game_off_the_list() {
        // the hidden list's rows may lack the flags
        for row in [
            json!({ "shop": "steam", "objectId": "1" }),
            json!({ "shop": "steam", "objectId": "1", "isConcealed": false }),
            json!({ "shop": "steam", "objectId": "1", "isConcealed": null, "isHiddenFromOthers": false }),
        ] {
            let plan = plan(
                &rows(std::slice::from_ref(&row)),
                &[pair("steam", "1")],
                &never,
            );
            assert!(plan.unhide.is_empty(), "{row}");
        }
        // one hidden row wins over another that shows the game
        let both = rows(&[
            json!({ "shop": "steam", "objectId": "1", "isConcealed": false, "isHiddenFromOthers": false }),
            json!({ "shop": "steam", "objectId": "1", "isConcealed": true }),
        ]);
        assert!(plan(&both, &[pair("steam", "1")], &never).unhide.is_empty());
        // and this device's own hidden record wins
        let shown = rows(&[
            json!({ "shop": "steam", "objectId": "1", "isConcealed": false, "isHiddenFromOthers": false }),
        ]);
        assert!(
            plan(&shown, &[pair("steam", "1")], &|_| true)
                .unhide
                .is_empty()
        );
    }

    #[test]
    fn custom_games_are_ignored() {
        let rows = rows(&[json!({ "shop": "custom", "objectId": "c", "isConcealed": true })]);
        assert_eq!(plan(&rows, &[], &never), Plan::default());
    }

    fn obj(value: Value) -> Obj {
        value.as_object().unwrap().clone()
    }

    fn keyset(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn the_migration_sets_what_this_device_knows_else_both() {
        let game = |extra: Value| -> Obj {
            let mut game = obj(json!({ "shop": "steam", "objectId": "1", "remoteId": null }));
            game.extend(obj(extra));
            game
        };
        assert_eq!(
            migration_flags(&game(json!({ "isConcealed": true }))),
            Some((false, true))
        );
        assert_eq!(
            migration_flags(&game(json!({ "isHiddenFromOthers": true }))),
            Some((true, false))
        );
        // a sign-in cleared the flags: both, as v4's migration
        assert_eq!(migration_flags(&game(json!({}))), Some((true, true)));
        for extra in [
            json!({ "isDeleted": true }),
            json!({ "shop": "custom" }),
            json!({ "source": "epic" }),
        ] {
            assert_eq!(migration_flags(&game(extra.clone())), None, "{extra}");
        }
    }

    #[test]
    fn only_listed_games_official_hydra_lacks_are_migrated() {
        let listed = keyset(&["steam:1", "steam:2", "steam:3"]);
        // steam:2 was hidden from a v5 client: on both, the reconcile's
        let official = keyset(&["steam:2", "steam:9"]);
        let started = BTreeMap::from([("steam:4".to_string(), 1)]);
        assert_eq!(
            migration_keys(&listed, &official, &started),
            keyset(&["steam:1", "steam:3", "steam:4"])
        );
    }

    #[test]
    fn the_upload_holds_back_listed_games_while_the_migration_is_pending() {
        let db = test_server::temp_db();
        let listed = obj(json!({ "shop": "steam", "objectId": "1" }));
        let other = obj(json!({ "shop": "steam", "objectId": "2" }));
        let (server, _) = test_server::serve_requests(|request| {
            if request.path == PATH {
                (
                    200,
                    json!([{ "shop": "steam", "objectId": "1" }]).to_string(),
                )
            } else {
                (500, String::new())
            }
        });
        let api = HydraApi::for_tests(&server, "u1");
        with_test_state(test_server::server_state(&server, &[FEATURE]), || {
            let hold = HoldBack::read(&db, &api);
            assert!(hold.holds(&listed));
            assert!(!hold.holds(&other));
        });
        // the list can't be read yet: every game waits
        let (down, _) = test_server::serve_requests(|_| (503, String::new()));
        with_test_state(test_server::server_state(&down, &[FEATURE]), || {
            let hold = HoldBack::read(&db, &HydraApi::for_tests(&down, "u1"));
            assert!(hold.holds(&listed) && hold.holds(&other));
        });
        // no server, or one without the feature: upstream's upload
        with_test_state(State::default(), || {
            assert!(!HoldBack::read(&db, &api).holds(&listed));
        });
        with_test_state(test_server::server_state(&server, &[]), || {
            assert!(!HoldBack::read(&db, &api).holds(&listed));
        });
        // migrated, for this account only
        db.put_in(MIGRATION_SUBLEVEL, "u1", &true).unwrap();
        with_test_state(test_server::server_state(&server, &[FEATURE]), || {
            assert!(!HoldBack::read(&db, &api).holds(&listed));
            let other_account = HydraApi::for_tests(&server, "u2");
            assert!(HoldBack::read(&db, &other_account).holds(&listed));
        });
    }

    #[test]
    fn a_game_added_but_not_hidden_is_finished_next_time() {
        use std::sync::atomic::AtomicU32;
        let conceals = Arc::new(AtomicU32::new(0));
        let seen = conceals.clone();
        let (base, log) = test_server::serve_requests(move |request| {
            match (request.method.as_str(), request.path.as_str()) {
                ("GET", PATH) => (
                    200,
                    json!([
                        { "shop": "steam", "objectId": "1" },
                        { "shop": "steam", "objectId": "2" },
                        { "shop": "steam", "objectId": "3" },
                    ])
                    .to_string(),
                ),
                ("PUT", "/profile/games/steam/1/conceal") => {
                    match seen.fetch_add(1, Ordering::SeqCst) {
                        // not on the profile yet, then a failure once added
                        0 => (404, json!({ "message": "game/not-found" }).to_string()),
                        1 => (500, String::new()),
                        _ => (
                            200,
                            json!({ "isConcealed": true, "isHiddenFromOthers": false }).to_string(),
                        ),
                    }
                }
                ("PUT", "/profile/games/steam/1/hide") => (
                    200,
                    json!({ "isConcealed": true, "isHiddenFromOthers": true }).to_string(),
                ),
                ("POST", "/profile/games") => (200, json!({ "id": "r1" }).to_string()),
                _ => (500, String::new()),
            }
        });
        let db = test_server::temp_db();
        for id in ["1", "2"] {
            db.put_in(
                keys::GAMES,
                &format!("steam:{id}"),
                &json!({ "shop": "steam", "objectId": id, "title": id, "remoteId": null }),
            )
            .unwrap();
        }
        let api = HydraApi::for_tests(&base, "u1");
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            // steam:2 is on the profile (a v5 client hid it): left alone;
            // steam:3 isn't in this library
            assert!(!migrate(&db, &api, "u1", &keyset(&["steam:2"])));
            assert!(!migrated(&db, "u1"));
            let started: BTreeMap<String, u32> = db.get_in(PENDING_SUBLEVEL, "u1").unwrap();
            assert_eq!(started, BTreeMap::from([("steam:1".to_string(), 1)]));
            // the next merge sees it on the profile, and finishes it
            assert!(migrate(&db, &api, "u1", &keyset(&["steam:1", "steam:2"])));
            assert!(migrated(&db, "u1"));
            assert_eq!(db.get_in::<Value>(PENDING_SUBLEVEL, "u1"), None);
        });
        assert_eq!(conceals.load(Ordering::SeqCst), 3);
        let record: Obj = db.get_in(keys::GAMES, "steam:1").unwrap();
        assert_eq!(record["isConcealed"], true);
        assert_eq!(record["isHiddenFromOthers"], true);
        let got = test_server::requests(&log);
        assert!(got.iter().all(|r| !r.path.contains("/steam/2")), "{got:?}");
        // the migration's own changes aren't mirrored back to the list
        assert!(got.iter().all(|r| r.method == "GET" || r.path != PATH));
    }

    #[test]
    fn the_migration_gives_up_on_a_game_after_a_few_runs() {
        let (base, _) = test_server::serve_requests(|request| {
            if request.method == "GET" && request.path == PATH {
                (
                    200,
                    json!([{ "shop": "steam", "objectId": "1" }]).to_string(),
                )
            } else {
                (500, String::new())
            }
        });
        let db = test_server::temp_db();
        db.put_in(
            keys::GAMES,
            "steam:1",
            &json!({ "shop": "steam", "objectId": "1", "remoteId": null }),
        )
        .unwrap();
        let api = HydraApi::for_tests(&base, "u1");
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            for _ in 1..MAX_ATTEMPTS {
                assert!(!migrate(&db, &api, "u1", &BTreeSet::new()));
            }
            assert!(migrate(&db, &api, "u1", &BTreeSet::new()));
        });
    }

    #[test]
    fn the_mirror_goes_to_the_server_only() {
        let (server, log) = test_server::serve_requests(|_| (200, String::new()));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        with_test_state(test_server::server_state(&server, &[FEATURE]), || {
            mirror(&api, "steam", "1", false, true);
            mirror(&api, "steam", "a b", false, false);
            mirror(&api, "custom", "c", true, true);
        });
        let got = test_server::requests(&log);
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].method.as_str(), got[0].path.as_str()),
            ("POST", PATH)
        );
        assert_eq!(got[0].body, json!({ "shop": "steam", "objectId": "1" }));
        assert_eq!(
            (got[1].method.as_str(), got[1].path.as_str()),
            ("DELETE", "/profile/hidden-games?shop=steam&objectId=a+b")
        );
        // no server, or one without the feature: nothing is sent anywhere
        let (official, official_log) = test_server::serve_requests(|_| (200, "{}".into()));
        let api = HydraApi::for_tests(&official, "u1");
        with_test_state(State::default(), || mirror(&api, "steam", "1", true, true));
        with_test_state(test_server::server_state(&server, &[]), || {
            mirror(&api, "steam", "1", true, true)
        });
        assert!(test_server::requests(&official_log).is_empty());
        assert_eq!(test_server::requests(&log).len(), 2);
    }
}
