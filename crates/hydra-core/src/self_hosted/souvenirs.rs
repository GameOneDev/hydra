//! Souvenirs on the self-hosted server.
//!
//! While a set-up server offers `souvenirs`, a souvenir's picture and record
//! go to the server instead of official Hydra, for any signed-in account (a
//! real subscriber included, so one account's souvenirs aren't split across
//! two hosts). Official Hydra keeps getting the unlocks the souvenir names,
//! exactly as v5 sends them without a souvenir.
//!
//! - **Gates** ([`allows`], [`has_subscription`], [`allows_session`]): a real
//!   subscription, or a server offering `souvenirs`. Not the synthetic
//!   subscription alone: it is on for any set-up server, one lacking
//!   `souvenirs` included. They don't wait for a probe (render paths).
//! - **Upload** ([`upload_host`], [`authorize`], [`synchronize`]): the
//!   worker's presign and `PUT /profile/games/achievements` follow
//!   [`UploadHost`]. The server's copy carries the game's keys; official
//!   gets `{id, achievements}`. The answer the worker reconciles is
//!   official's, with only the server's souvenir acknowledgements in it.
//! - **List** ([`list`]): a profile's souvenirs from the server first, then
//!   official Hydra when the server has none to show. Signed-out viewers
//!   only ever read official Hydra (the server needs a bearer).
//! - **Writes** ([`write_route`]): like, report, visibility and delete go to
//!   the host that listed the souvenir (remembered by id), chosen in
//!   `route_request`.
//! - **Account visibility** ([`mirror_visibility`]): official's
//!   `souvenirsVisibility` copied to the server, which defaults to private.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hydra_db::{Db, keys};
use serde_json::{Value, json};

use super::router::{Target, with_target};
use super::{State, mirror};
use crate::api::{ApiError, HydraApi, Options};
use crate::souvenir_worker::policy::SOUVENIR_SUBSCRIPTION_ERROR_CODE;

pub const FEATURE: &str = "souvenirs";
const PRESIGN_PATH: &str = "/presigned-urls/achievement-image";
const SYNC_PATH: &str = "/profile/games/achievements";
const VISIBILITY_PATH: &str = "/profile/souvenirs-visibility";
/// `policy`'s souvenir conflict code (private there).
const SOUVENIR_CONFLICT_CODE: &str = "achievements/souvenir-conflict";
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// The remembered souvenir ids are dropped past this many.
const MAX_REMEMBERED: usize = 5000;

/// A set-up server offers souvenirs. Doesn't wait for a probe.
pub fn takes_them() -> bool {
    super::offers(FEATURE)
}

/// The souvenir gate for a stored user: a real subscription, or a server
/// offering souvenirs (with the synthetic subscription it puts on
/// `/profile/me`).
pub fn allows(user: &Value) -> bool {
    crate::subscription::is_real_active(user)
        || (crate::subscription::is_active(user) && takes_them())
}

/// [`allows`] for the stored user.
pub fn has_subscription(db: &Db) -> bool {
    crate::subscription::has_real_active_subscription(db)
        || (crate::subscription::has_active_subscription(db) && takes_them())
}

/// The capture and tracking gates' reading of the server: it offers
/// souvenirs, or it is set up and hasn't answered yet. A souvenir taken in
/// that window is queued, and the upload decides once the server answers
/// ([`UploadHost::Hold`], then [`UploadHost::NoSubscription`] if it turns
/// out not to take them). Not for render paths or the worker's resume.
pub fn may_take_them() -> bool {
    takes_them() || {
        let state = super::state();
        state.is_enabled() && !state.has_capabilities()
    }
}

/// [`has_subscription`] for the capture and tracking gates (see
/// [`may_take_them`]).
pub fn may_capture(db: &Db) -> bool {
    crate::subscription::has_real_active_subscription(db)
        || (crate::subscription::has_active_subscription(db) && may_take_them())
}

/// [`allows_session`] for the capture and tracking gates (see
/// [`may_take_them`]).
pub fn may_capture_session(real: bool, any: bool) -> bool {
    real || (any && may_take_them())
}

/// [`allows`] from a session's two flags (`real`: a real subscription;
/// `any`: the synthetic one counted too).
pub fn allows_session(real: bool, any: bool) -> bool {
    real || (any && takes_them())
}

/// A pause under this subscription is stamped with its expiry (the worker
/// resumes a paused souvenir only on a refresh with another expiry). The
/// synthetic subscription's expiry never changes, so it stamps only while
/// the server takes souvenirs (a pause then is the worker's own failure
/// cap, which a refresh mustn't undo); a pause for want of a server taking
/// them stays unstamped, and resumes on the first refresh once one does.
pub fn stamps_pause(subscription: &Value) -> bool {
    !super::subscription::is_synthetic(subscription) || takes_them()
}

/// Where a souvenir upload goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadHost {
    /// The set-up server, which offers souvenirs.
    Server,
    /// Official Hydra: a real subscriber with no server, or whose server
    /// lacks souvenirs.
    Official,
    /// A server is set up but its capabilities aren't known, or it says
    /// this launcher is too old for it: retried later (a network failure,
    /// which no retry cap counts), and a real subscriber's souvenirs aren't
    /// sent to official meanwhile.
    Hold,
    /// No server taking souvenirs and no real subscription (a souvenir
    /// queued for a server that is gone included): paused until either
    /// changes, without asking official Hydra.
    NoSubscription,
}

/// The upload host from a state and the real subscription.
pub fn upload_host_of(state: &State, real_subscription: bool) -> UploadHost {
    if !state.is_enabled() {
        return if real_subscription {
            UploadHost::Official
        } else {
            UploadHost::NoSubscription
        };
    }
    // unknown yet, or this launcher too old for the server: kept for the
    // server (never sent to official Hydra meanwhile)
    if !state.has_capabilities() || state.client_blocked() {
        return UploadHost::Hold;
    }
    if state.supports(FEATURE) {
        UploadHost::Server
    } else if real_subscription {
        UploadHost::Official
    } else {
        UploadHost::NoSubscription
    }
}

/// [`upload_host_of`] now, after the server's first probe. Worker threads.
pub fn upload_host(db: &Db) -> UploadHost {
    if super::is_enabled() {
        super::wait_for_first_probe();
    }
    upload_host_of(
        &super::state(),
        crate::subscription::has_real_active_subscription(db),
    )
}

fn held() -> ApiError {
    if super::state().client_blocked() {
        return ApiError::Network(super::router::CLIENT_BLOCKED.into());
    }
    ApiError::Network("the self-hosted server hasn't answered yet".into())
}

/// What official Hydra answers without a subscription: the worker pauses
/// the souvenir (`policy`), and resumes it once the gate opens.
fn no_subscription() -> ApiError {
    ApiError::Status {
        status: 403,
        body: Some(json!({ "code": SOUVENIR_SUBSCRIPTION_ERROR_CODE })),
    }
}

/// The host a reservation was made at: official Hydra, or the server at a
/// URL.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reserved {
    Official,
    Server(String),
}

/// The host of each souvenir's last reservation, by client id: the worker
/// reserves (`authorize`) at the start of every attempt, so the memory of
/// this run is enough.
static RESERVED: Mutex<Option<HashMap<String, Reserved>>> = Mutex::new(None);

fn with_reserved<R>(f: impl FnOnce(&mut HashMap<String, Reserved>) -> R) -> R {
    let mut slot = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
    f(slot.get_or_insert_with(HashMap::new))
}

fn reserved_at(host: UploadHost) -> Option<Reserved> {
    match host {
        UploadHost::Official => Some(Reserved::Official),
        UploadHost::Server => super::url().map(Reserved::Server),
        UploadHost::Hold | UploadHost::NoSubscription => None,
    }
}

fn client_id_of(body: &Value) -> Option<String> {
    body.get("clientId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// The client id of a sync's souvenir.
fn synced_client_id(body: &Value) -> Option<String> {
    body.get("souvenirs")
        .and_then(Value::as_array)
        .and_then(|souvenirs| souvenirs.first())
        .and_then(client_id_of)
}

/// The reservation is at another host than the sync would go to (the server
/// was removed, switched or changed its features meanwhile): the worker
/// reserves again at the current host (`policy`: `ReauthorizeSameId`), so
/// neither host gets the other's image key.
fn reserved_elsewhere(client_id: &str) -> ApiError {
    ApiError::Status {
        status: 409,
        body: Some(json!({
            "code": SOUVENIR_CONFLICT_CODE,
            "reason": "reservation_not_found",
            "clientId": client_id,
        })),
    }
}

/// The worker's `POST /presigned-urls/achievement-image`.
pub fn authorize(api: &HydraApi, db: &Db, body: &Value) -> Result<Value, ApiError> {
    let host = upload_host(db);
    let answer = match host {
        UploadHost::Server => {
            if crate::test_mode::skip("self-hosted souvenir upload") {
                return Err(held());
            }
            with_target(Target::SelfHosted, || {
                api.post(PRESIGN_PATH, body, Options::default())
            })
        }
        UploadHost::Official => with_target(Target::Official, || {
            api.post(PRESIGN_PATH, body, Options::default())
        }),
        UploadHost::Hold => Err(held()),
        UploadHost::NoSubscription => Err(no_subscription()),
    }?;
    if let (Some(id), Some(at)) = (client_id_of(body), reserved_at(host)) {
        with_reserved(|reserved| reserved.insert(id, at));
    }
    Ok(answer)
}

/// The server's copy of the worker's PUT: the body with the game's keys.
pub fn with_game_keys(db: &Db, game_key: &str, body: &Value) -> Value {
    let mut body = body.clone();
    let (shop, object_id) = game_key.split_once(':').unwrap_or((game_key, ""));
    body["objectId"] = json!(object_id);
    body["shop"] = json!(shop);
    // left out when unknown: the server keeps what it has
    let import = db
        .get_in::<Value>(keys::GAMES, game_key)
        .and_then(|game| game.get("hasActiveSteamImport").and_then(Value::as_bool));
    if let Some(import) = import {
        body["hasActiveSteamImport"] = json!(import);
    }
    body
}

/// Official's copy: the body without its souvenirs (what v5 sends when a
/// sync carries none).
pub fn without_souvenirs(body: &Value) -> Value {
    let mut body = body.clone();
    if let Some(map) = body.as_object_mut() {
        map.remove("souvenirs");
    }
    body
}

/// The answer the worker acknowledges and reconciles: official's, with the
/// server's souvenir acknowledgements. Without a usable official answer,
/// the server's without its achievements, so the server's list never
/// reaches the local unlocks.
pub fn combine_answers(official: Option<&Value>, server: &Value) -> Value {
    let souvenirs = server.get("souvenirs").cloned().unwrap_or(json!([]));
    match official.filter(|answer| answer.is_object()) {
        Some(official) => {
            let mut answer = official.clone();
            answer["souvenirs"] = souvenirs;
            answer
        }
        None => {
            let mut answer = server.clone();
            if let Some(map) = answer.as_object_mut() {
                map.remove("achievements");
            }
            answer
        }
    }
}

/// The worker's `PUT /profile/games/achievements`, under its request lock.
pub fn synchronize(
    api: &HydraApi,
    db: &Db,
    game_key: &str,
    body: &Value,
    options: Options,
) -> Result<Value, ApiError> {
    if body.get("souvenirs").is_none() {
        // the recovery PUT: the unlocks only, official's as in v5
        return api.put(SYNC_PATH, body, options);
    }
    let host = upload_host(db);
    // the souvenir goes where its picture was reserved, or is reserved again
    if let Some(id) = synced_client_id(body) {
        let reserved = with_reserved(|reserved| reserved.get(&id).cloned());
        if reserved.is_some_and(|at| reserved_at(host).as_ref() != Some(&at)) {
            return Err(reserved_elsewhere(&id));
        }
    }
    let answer = match host {
        UploadHost::Official => with_target(Target::Official, || api.put(SYNC_PATH, body, options)),
        UploadHost::Hold => Err(held()),
        UploadHost::NoSubscription => Err(no_subscription()),
        UploadHost::Server => {
            if crate::test_mode::skip("self-hosted souvenir sync") {
                return Err(held());
            }
            let user_id = api
                .auth_context()
                .map(|context| context.user_id)
                .unwrap_or_default();
            // a queued reset of this game's achievements goes first (one the
            // server can be sent: it offers achievements)
            if super::offers(mirror::FEATURE) && mirror::reset_pending(db, &user_id, game_key) {
                retry_resets_soon(api);
                return Err(ApiError::Network(
                    "the game's achievement reset hasn't reached the server yet".into(),
                ));
            }
            let official = with_target(Target::Official, || {
                api.put(SYNC_PATH, &without_souvenirs(body), options)
            })
            .map_err(|e| log::warn!(target: "achievements", "souvenir sync: official copy: {e}"))
            .ok();
            let server = with_target(Target::SelfHosted, || {
                api.put(SYNC_PATH, &with_game_keys(db, game_key, body), options)
            })?;
            Ok(combine_answers(official.as_ref(), &server))
        }
    }?;
    if let Some(id) = synced_client_id(body) {
        with_reserved(|reserved| reserved.remove(&id));
    }
    Ok(answer)
}

/// Queues the saved resets again, at most once a minute: a souvenir held
/// behind one would otherwise wait for the next start (a reset that failed
/// once is not retried while the app runs).
fn retry_resets_soon(api: &HydraApi) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
        return;
    }
    *last = Some(Instant::now());
    drop(last);
    mirror::retry_resets(api);
}

/// Which host listed a profile's page or a souvenir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Host {
    Official,
    SelfHosted,
}

/// Who listed what, keyed by the server's URL. Not by account: a souvenir
/// listed from one host is that host's whoever asks.
#[derive(Default)]
struct Sources {
    by_profile: HashMap<String, Host>,
    by_souvenir: HashMap<String, Host>,
    /// `by_souvenir`'s keys, oldest first (evicted past [`MAX_REMEMBERED`]).
    order: VecDeque<String>,
    /// Ids any server listed, kept across server changes: a write on one is
    /// never sent to official Hydra (see [`write_route`]).
    from_servers: HashSet<String>,
    from_servers_order: VecDeque<String>,
}

impl Sources {
    fn insert(&mut self, key: String, host: Host) {
        if self.by_souvenir.insert(key.clone(), host).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > MAX_REMEMBERED {
            if let Some(old) = self.order.pop_front() {
                self.by_souvenir.remove(&old);
            }
        }
    }

    fn insert_server_id(&mut self, id: String) {
        if self.from_servers.insert(id.clone()) {
            self.from_servers_order.push_back(id);
        }
        while self.from_servers_order.len() > MAX_REMEMBERED {
            if let Some(old) = self.from_servers_order.pop_front() {
                self.from_servers.remove(&old);
            }
        }
    }
}

/// The key the own profile's host is also kept under: the write paths under
/// `/profile/souvenirs/` carry no account.
const ME: &str = "@me";

static SOURCES: Mutex<Option<Sources>> = Mutex::new(None);

fn with_sources<R>(f: impl FnOnce(&mut Sources) -> R) -> R {
    let mut slot = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    f(slot.get_or_insert_with(Sources::default))
}

/// Forgets every remembered host (the server changed). The ids servers
/// listed are kept.
pub fn forget() {
    with_sources(|sources| {
        sources.by_profile.clear();
        sources.by_souvenir.clear();
        sources.order.clear();
    });
}

fn id_of(item: &Value) -> Option<String> {
    match item.get("id")? {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

fn items(page: &Value) -> Option<&Vec<Value>> {
    page.get("items").and_then(Value::as_array)
}

/// The key of a souvenir id as a write's path carries it.
fn souvenir_key(url: &str, id: &str) -> String {
    format!("{url}|{id}")
}

fn remember(url: &str, user_id: &str, is_me: bool, page: &Value, host: Host) {
    with_sources(|sources| {
        sources.by_profile.insert(format!("{url}|{user_id}"), host);
        if is_me {
            sources.by_profile.insert(format!("{url}|{ME}"), host);
        }
        for id in items(page).into_iter().flatten().filter_map(id_of) {
            let encoded = crate::screenshots::feed::encode_component(&id);
            if host == Host::SelfHosted {
                sources.insert_server_id(encoded.clone());
            }
            sources.insert(souvenir_key(url, &encoded), host);
        }
    });
}

fn profile_host(url: &str, user_id: &str) -> Option<Host> {
    with_sources(|sources| sources.by_profile.get(&format!("{url}|{user_id}")).copied())
}

/// The profile's Souvenirs tab count: the listed total when the server
/// listed them (official's `souvenirsCount` counts official's), else the
/// larger of the two, as v5 shows it.
pub fn tab_count(user_id: &str, official: i64, listed: i64) -> i64 {
    let from_server = super::url()
        .filter(|_| super::is_enabled())
        .is_some_and(|url| profile_host(&url, user_id) == Some(Host::SelfHosted));
    if from_server {
        listed
    } else {
        official.max(listed)
    }
}

/// The server's first page has nothing to show and doesn't say why: the
/// profile's souvenirs are official Hydra's (v4's
/// shouldReadSouvenirsFromOfficial).
pub fn should_read_from_official(page: &Value, skip: usize) -> bool {
    skip == 0
        && page.get("hiddenReason").is_none_or(Value::is_null)
        && items(page).is_some_and(Vec::is_empty)
}

/// A server page that is one (a 2xx with another body isn't).
fn is_page(page: &Value) -> bool {
    items(page).is_some()
}

/// `GET /users/{id}/souvenirs` (`path`, `query` and `options` as v5 sends
/// them): from the server first, then official Hydra (see the module doc).
/// Worker threads.
pub fn list(
    api: &HydraApi,
    user_id: &str,
    path: &str,
    query: &[(&str, String)],
    options: Options,
    skip: usize,
) -> Result<Value, ApiError> {
    let official = || with_target(Target::Official, || api.get(path, query, options));
    if !options.needs_auth || !api.is_logged_in() || !super::is_enabled() {
        return official();
    }
    super::wait_for_first_probe();
    let Some(url) = super::url() else {
        return official();
    };
    // this launcher too old for the server: its list isn't read, and
    // official's doesn't stand in for it
    if super::state().client_blocked() {
        return Err(ApiError::Network(super::router::CLIENT_BLOCKED.into()));
    }
    let is_me = api
        .auth_context()
        .is_some_and(|context| context.user_id == user_id);
    // official's pages are remembered too: once the server takes souvenirs,
    // a write on one of these still goes to official Hydra
    let from_official = || {
        let page = official()?;
        remember(&url, user_id, is_me, &page, Host::Official);
        Ok(page)
    };
    if !takes_them() {
        return from_official();
    }
    let previous = profile_host(&url, user_id);
    // a later page of a list the server gave stays the server's: its error
    // is the answer (official's page N would be another list)
    let continues_server = skip > 0 && previous == Some(Host::SelfHosted);
    // a server known to be down doesn't hold the page
    if super::status().error.is_some() && !continues_server {
        return from_official();
    }
    if skip > 0 && previous == Some(Host::Official) {
        return from_official();
    }
    let server_options = Options {
        timeout: Some(LIST_TIMEOUT),
        ..options
    };
    let server = with_target(Target::SelfHosted, || api.get(path, query, server_options));
    let page = match server {
        Ok(page) if is_page(&page) => page,
        Ok(_) if continues_server => {
            return Err(ApiError::Network(
                "the self-hosted server's answer isn't a page".into(),
            ));
        }
        Ok(_) => return from_official(),
        Err(error) => {
            log::warn!(target: "hydra/self-hosted", "souvenirs: {error}");
            if continues_server {
                return Err(error);
            }
            return from_official();
        }
    };
    let empty = skip == 0 && items(&page).is_some_and(Vec::is_empty);
    if !empty {
        remember(&url, user_id, is_me, &page, Host::SelfHosted);
        return Ok(page);
    }
    // nothing on the server: official's, if it has any to show; a hidden
    // server tab stays hidden only when official shows nothing either
    let hidden = !should_read_from_official(&page, skip);
    match official() {
        Ok(answer) if !hidden || items(&answer).is_some_and(|i| !i.is_empty()) => {
            remember(&url, user_id, is_me, &answer, Host::Official);
            Ok(answer)
        }
        // nothing to show from either; official's error, unless the server
        // said why its tab is empty
        Err(error) if !hidden => Err(error),
        Ok(_) | Err(_) => {
            remember(&url, user_id, is_me, &page, Host::SelfHosted);
            Ok(page)
        }
    }
}

/// The souvenir id in a write's path and the profile it belongs to (the
/// owner, or [`ME`]): `POST /users/{owner}/souvenirs/{id}/like` and
/// `/report`, `PATCH /profile/souvenirs/{id}/visibility`, `DELETE
/// /profile/souvenirs/{id}`.
fn write_id(path: &str) -> Option<(&str, &str)> {
    let path = path.split('?').next().unwrap_or(path);
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let (owner, id) = match seg.as_slice() {
        ["users", owner, "souvenirs", id, "like" | "report"] => (*owner, *id),
        ["profile", "souvenirs", id, "visibility"] | ["profile", "souvenirs", id] => (ME, *id),
        _ => return None,
    };
    (!id.is_empty()).then_some((owner, id))
}

/// A souvenir write (see [`write_id`]).
pub fn is_write_path(path: &str) -> bool {
    write_id(path).is_some()
}

/// Where a souvenir write goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteRoute {
    /// The table's own route (not a souvenir write, or nothing known).
    Table,
    To(Target),
    /// Not sent: a souvenir a server listed, with no server now that has it
    /// (official Hydra never gets a server's souvenir id).
    Refuse,
}

/// The host a souvenir write goes to: the one that listed the souvenir;
/// else the one that listed its profile; else the server when it offers
/// souvenirs. A souvenir some server listed never goes to official Hydra.
pub fn write_route(state: &State, path: &str) -> WriteRoute {
    let Some((owner, id)) = write_id(path) else {
        return WriteRoute::Table;
    };
    let url = state.url.as_deref().filter(|_| state.is_enabled());
    let (remembered, profile, from_server) = with_sources(|sources| {
        let remembered =
            url.and_then(|url| sources.by_souvenir.get(&souvenir_key(url, id)).copied());
        let profile =
            url.and_then(|url| sources.by_profile.get(&format!("{url}|{owner}")).copied());
        (remembered, profile, sources.from_servers.contains(id))
    });
    // this launcher too old for the server: a souvenir not known to be
    // official's is the server's (the router then refuses it), never sent
    // to official Hydra
    let blocked = url.is_some() && state.client_blocked();
    let host = remembered.or(profile).or_else(|| {
        (url.is_some() && (blocked || state.supports(FEATURE))).then_some(Host::SelfHosted)
    });
    match host {
        Some(Host::SelfHosted) => WriteRoute::To(Target::SelfHosted),
        Some(Host::Official) if remembered.is_some() || !from_server => {
            WriteRoute::To(Target::Official)
        }
        _ if from_server => WriteRoute::Refuse,
        _ => WriteRoute::Table,
    }
}

static VISIBILITY_SENT: Mutex<Option<String>> = Mutex::new(None);
/// Held for a whole send: one visibility request at a time.
static VISIBILITY_SENDING: Mutex<()> = Mutex::new(());
/// The account to send last asked for (the mirror thread sends this one,
/// not the one it was spawned with, so an older value never lands last).
static VISIBILITY_WANTED: Mutex<Option<Value>> = Mutex::new(None);

/// The visibility mirror's dedupe key: the server, the account and its
/// value; None when there's nothing to send.
pub fn mirror_key(url: Option<&str>, user: &Value) -> Option<String> {
    let url = url?;
    let id = user
        .get("id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())?;
    let visibility = user
        .get("souvenirsVisibility")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())?;
    Some(format!("{url}|{id}|{visibility}"))
}

/// Sends the account's `souvenirsVisibility` to the server unless this
/// server already has this value. Blocking; true when a request was sent
/// and answered.
pub fn mirror_now(api: &HydraApi, user: &Value) -> bool {
    let _sending = VISIBILITY_SENDING.lock().unwrap_or_else(|e| e.into_inner());
    send_visibility(api, user)
}

fn send_visibility(api: &HydraApi, user: &Value) -> bool {
    if !api.is_logged_in()
        || !takes_them()
        || crate::dry_run::souvenirs()
        || crate::test_mode::skip("self-hosted souvenir visibility")
    {
        return false;
    }
    let Some(key) = mirror_key(super::url().as_deref(), user) else {
        return false;
    };
    {
        let mut sent = VISIBILITY_SENT.lock().unwrap_or_else(|e| e.into_inner());
        if sent.as_deref() == Some(key.as_str()) {
            return false;
        }
        *sent = Some(key.clone());
    }
    let visibility = user.get("souvenirsVisibility").cloned().unwrap_or_default();
    let result = with_target(Target::SelfHosted, || {
        api.patch(
            VISIBILITY_PATH,
            &json!({ "visibility": visibility }),
            Options {
                needs_auth: true,
                timeout: Some(LIST_TIMEOUT),
            },
        )
    });
    match result {
        Ok(_) => true,
        Err(error) => {
            log::warn!(target: "hydra/self-hosted", "souvenir visibility: {error}");
            let mut sent = VISIBILITY_SENT.lock().unwrap_or_else(|e| e.into_inner());
            if sent.as_deref() == Some(key.as_str()) {
                *sent = None;
            }
            false
        }
    }
}

/// [`mirror_now`] on a thread of its own, when there's something to send.
pub fn mirror_visibility(api: Arc<HydraApi>, user: &Value) {
    if !takes_them() || mirror_key(super::url().as_deref(), user).is_none() {
        return;
    }
    *VISIBILITY_WANTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(user.clone());
    let spawned = std::thread::Builder::new()
        .name("self-hosted-souvenir-visibility".into())
        .spawn(move || {
            crate::api_gate::with_priority(crate::api_gate::Priority::Background, || {
                let _sending = VISIBILITY_SENDING.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = VISIBILITY_WANTED
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(user) = wanted {
                    send_visibility(&api, &user);
                }
            });
        });
    if let Err(error) = spawned {
        log::warn!(target: "hydra/self-hosted", "souvenir visibility: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{test_server, with_test_state};

    /// A server that takes souvenirs (a 5.x one: see `compat`).
    const TAKES_THEM: &[&str] = &[FEATURE, crate::self_hosted::compat::LAUNCHER_5];

    fn server(features: &[&str]) -> State {
        test_server::server_state("https://cloud.example.com", features)
    }

    /// A server taking souvenirs whose minimum launcher is above this one.
    fn blocking() -> State {
        let mut state = server(TAKES_THEM);
        if let Some(caps) = state.capabilities.as_mut() {
            caps.launcher = Some(super::super::compat::LauncherRequirement {
                minimum: Some("999.0.0".into()),
                ..Default::default()
            });
        }
        state
    }

    fn unknown() -> State {
        State {
            url: Some("https://cloud.example.com".into()),
            capabilities: None,
        }
    }

    #[test]
    fn the_gate_needs_a_real_subscription_or_a_server_offering_souvenirs() {
        let synthetic = json!({ "subscription": super::super::subscription::synthetic() });
        let real =
            json!({ "subscription": { "id": "plan", "expiresAt": "2999-01-01T00:00:00.000Z" } });
        with_test_state(server(TAKES_THEM), || {
            assert!(allows(&synthetic));
            assert!(allows(&real));
            assert!(allows_session(false, true));
        });
        with_test_state(server(&["cloud-saves"]), || {
            assert!(!allows(&synthetic));
            assert!(allows(&real));
            assert!(!allows_session(false, true));
            assert!(allows_session(true, true));
        });
        with_test_state(unknown(), || assert!(!allows(&synthetic)));
        with_test_state(State::default(), || {
            assert!(!allows(&synthetic));
            assert!(allows(&real));
            assert!(!allows_session(false, true));
        });
    }

    #[test]
    fn a_synthetic_pause_is_stamped_only_while_the_server_takes_souvenirs() {
        let synthetic = super::super::subscription::synthetic();
        let real = json!({ "id": "plan", "expiresAt": "2999-01-01T00:00:00.000Z" });
        with_test_state(server(TAKES_THEM), || {
            assert!(stamps_pause(&synthetic));
            assert!(stamps_pause(&real));
        });
        for state in [server(&["cloud-saves"]), unknown()] {
            with_test_state(state, || {
                assert!(!stamps_pause(&synthetic));
                assert!(stamps_pause(&real));
            });
        }
    }

    #[test]
    fn the_upload_host_table() {
        // no server: official for a real subscriber only (a souvenir queued
        // for a server that is gone never reaches official's presign)
        assert_eq!(
            upload_host_of(&State::default(), true),
            UploadHost::Official
        );
        assert_eq!(
            upload_host_of(&State::default(), false),
            UploadHost::NoSubscription
        );
        assert_eq!(upload_host_of(&unknown(), true), UploadHost::Hold);
        assert_eq!(
            upload_host_of(&server(TAKES_THEM), true),
            UploadHost::Server
        );
        assert_eq!(
            upload_host_of(&server(&["cloud-saves"]), true),
            UploadHost::Official
        );
        assert_eq!(
            upload_host_of(&server(&["cloud-saves"]), false),
            UploadHost::NoSubscription
        );
        // a server too old for launcher 5.x's souvenirs doesn't take them
        assert_eq!(
            upload_host_of(&server(&[FEATURE]), true),
            UploadHost::Official
        );
        assert_eq!(
            upload_host_of(&server(&[FEATURE]), false),
            UploadHost::NoSubscription
        );
        // this launcher too old for the server: kept for it, never official
        assert_eq!(upload_host_of(&blocking(), true), UploadHost::Hold);
        assert_eq!(upload_host_of(&blocking(), false), UploadHost::Hold);
    }

    #[test]
    fn a_blocked_launcher_never_sends_an_unknown_souvenir_write_to_official() {
        // the server's (the router then refuses it), not the table's
        assert_eq!(
            write_route(&blocking(), "/profile/souvenirs/b-unknown"),
            WriteRoute::To(Target::SelfHosted)
        );
        assert_eq!(
            crate::self_hosted::router::route(
                &blocking(),
                "/profile/souvenirs/b-unknown",
                Some(Target::SelfHosted)
            ),
            crate::self_hosted::router::Route::Refused(
                crate::self_hosted::router::CLIENT_BLOCKED.into()
            )
        );
    }

    #[test]
    fn an_empty_first_page_that_says_nothing_reads_official() {
        let empty = json!({ "items": [], "hiddenReason": null });
        assert!(should_read_from_official(&empty, 0));
        assert!(should_read_from_official(&json!({ "items": [] }), 0));
        assert!(!should_read_from_official(
            &json!({ "items": [], "hiddenReason": "PRIVATE" }),
            0
        ));
        assert!(!should_read_from_official(&empty, 12));
        assert!(!should_read_from_official(
            &json!({ "items": [{ "id": "a" }] }),
            0
        ));
        assert!(!should_read_from_official(&Value::Null, 0));
    }

    #[test]
    fn writes_follow_the_remembered_host() {
        let state = server(TAKES_THEM);
        assert_eq!(
            write_route(&State::default(), "/profile/souvenirs/w1"),
            WriteRoute::Table
        );
        assert_eq!(
            write_route(&state, "/users/x/souvenirs/w-unknown/like"),
            WriteRoute::To(Target::SelfHosted)
        );
        assert_eq!(
            write_route(&server(&["cloud-saves"]), "/profile/souvenirs/w-unknown"),
            WriteRoute::Table
        );
        remember(
            "https://cloud.example.com",
            "owner-w",
            false,
            &json!({ "items": [{ "id": "w-official" }, { "id": 77 }] }),
            Host::Official,
        );
        for path in [
            "/users/owner-w/souvenirs/w-official/like",
            "/users/owner-w/souvenirs/w-official/report",
            "/profile/souvenirs/w-official/visibility",
            "/profile/souvenirs/w-official",
            "/profile/souvenirs/77",
        ] {
            assert_eq!(
                write_route(&state, path),
                WriteRoute::To(Target::Official),
                "{path}"
            );
        }
        // not writes
        for path in [
            "/profile/souvenirs-visibility",
            "/users/x/souvenirs",
            "/users/x/souvenirs/compare-like",
            "/profile/souvenirs",
        ] {
            assert!(!is_write_path(path), "{path}");
            assert_eq!(write_route(&state, path), WriteRoute::Table, "{path}");
        }
    }

    #[test]
    fn a_souvenir_a_server_listed_never_goes_to_official() {
        let url = "https://cloud.example.com";
        remember(
            url,
            "owner-r",
            false,
            &json!({ "items": [{ "id": "r-server" }] }),
            Host::SelfHosted,
        );
        let like = "/users/owner-r/souvenirs/r-server/like";
        assert_eq!(
            write_route(&server(TAKES_THEM), like),
            WriteRoute::To(Target::SelfHosted)
        );
        // the server removed, or switched to one without souvenirs (its
        // memory starts empty): not sent at all
        let switched = test_server::server_state("https://switched.example.com", &["cloud-saves"]);
        for state in [State::default(), switched] {
            assert_eq!(write_route(&state, like), WriteRoute::Refuse);
            assert_eq!(
                write_route(&state, "/profile/souvenirs/r-server"),
                WriteRoute::Refuse
            );
        }
        with_test_state(State::default(), || {
            assert!(matches!(
                super::super::route_request(like),
                super::super::router::Route::Refused(_)
            ));
        });
    }

    #[test]
    fn an_unknown_souvenir_follows_its_profiles_host() {
        let url = "https://profiles.example.com";
        remember(
            url,
            "owner-p",
            true,
            &json!({ "items": [] }),
            Host::Official,
        );
        let state = test_server::server_state(url, TAKES_THEM);
        assert_eq!(
            write_route(&state, "/users/owner-p/souvenirs/p-later/like"),
            WriteRoute::To(Target::Official)
        );
        // the own profile's writes carry no account
        assert_eq!(
            write_route(&state, "/profile/souvenirs/p-later/visibility"),
            WriteRoute::To(Target::Official)
        );
    }

    #[test]
    fn the_tab_counts_the_servers_souvenirs_when_it_listed_them() {
        let url = "https://counts.example.com";
        remember(
            url,
            "owner-c",
            false,
            &json!({ "items": [{ "id": "c-1" }] }),
            Host::SelfHosted,
        );
        remember(
            url,
            "owner-o",
            false,
            &json!({ "items": [] }),
            Host::Official,
        );
        with_test_state(test_server::server_state(url, TAKES_THEM), || {
            assert_eq!(tab_count("owner-c", 5, 2), 2);
            assert_eq!(tab_count("owner-o", 5, 2), 5);
            assert_eq!(tab_count("owner-new", 1, 3), 3);
        });
        with_test_state(State::default(), || {
            assert_eq!(tab_count("owner-c", 5, 2), 5);
        });
    }

    #[test]
    fn the_oldest_remembered_souvenirs_go_first() {
        let mut sources = Sources::default();
        for i in 0..=MAX_REMEMBERED {
            sources.insert(format!("u|{i}"), Host::Official);
        }
        assert_eq!(sources.by_souvenir.len(), MAX_REMEMBERED);
        assert!(!sources.by_souvenir.contains_key("u|0"));
        assert!(sources.by_souvenir.contains_key("u|1"));
        assert!(
            sources
                .by_souvenir
                .contains_key(&format!("u|{MAX_REMEMBERED}"))
        );
    }

    #[test]
    fn capture_waits_for_an_unknown_server_and_render_paths_dont() {
        with_test_state(unknown(), || {
            assert!(may_take_them());
            assert!(may_capture_session(false, true));
            assert!(!may_capture_session(false, false));
            assert!(!takes_them());
            assert!(!allows_session(false, true));
        });
        with_test_state(server(&["cloud-saves"]), || {
            assert!(!may_take_them());
        });
        with_test_state(State::default(), || {
            assert!(!may_take_them());
        });
    }

    #[test]
    fn the_server_copy_has_game_keys_and_official_none_of_the_souvenirs() {
        let db = test_server::temp_db();
        db.put_in(
            keys::GAMES,
            "steam:42",
            &json!({ "hasActiveSteamImport": true }),
        )
        .expect("put");
        let body = json!({ "id": "r1", "achievements": [{ "name": "A" }], "souvenirs": [{ "clientId": "c" }] });
        let server = with_game_keys(&db, "steam:42", &body);
        assert_eq!(server["objectId"], "42");
        assert_eq!(server["shop"], "steam");
        assert_eq!(server["hasActiveSteamImport"], true);
        assert_eq!(server["souvenirs"], body["souvenirs"]);
        assert_eq!(
            without_souvenirs(&body),
            json!({ "id": "r1", "achievements": [{ "name": "A" }] })
        );
    }

    #[test]
    fn the_worker_reconciles_officials_unlocks_only() {
        let server = json!({
            "shop": "steam", "objectId": "42",
            "achievements": [{ "name": "SERVER_ONLY" }],
            "souvenirs": [{ "clientId": "c", "id": "s1" }],
        });
        let official =
            json!({ "shop": "steam", "objectId": "42", "achievements": [{ "name": "A" }] });
        let answer = combine_answers(Some(&official), &server);
        assert_eq!(answer["achievements"], official["achievements"]);
        assert_eq!(answer["souvenirs"], server["souvenirs"]);
        let alone = combine_answers(None, &server);
        assert!(alone.get("achievements").is_none());
        assert_eq!(alone["souvenirs"], server["souvenirs"]);
        assert_eq!(alone["shop"], "steam");
        // official's 2xx without a JSON body isn't an answer
        assert!(
            combine_answers(Some(&Value::Null), &server)
                .get("achievements")
                .is_none()
        );
    }

    #[test]
    fn the_visibility_key_names_the_server_the_account_and_the_value() {
        let user = json!({ "id": "u", "souvenirsVisibility": "PUBLIC" });
        assert_eq!(mirror_key(None, &user), None);
        assert_eq!(mirror_key(Some("https://a"), &json!({ "id": "u" })), None);
        let key = mirror_key(Some("https://a"), &user);
        assert_eq!(key.as_deref(), Some("https://a|u|PUBLIC"));
        assert_ne!(mirror_key(Some("https://b"), &user), key);
        assert_ne!(
            mirror_key(
                Some("https://a"),
                &json!({ "id": "u", "souvenirsVisibility": "PRIVATE" })
            ),
            key
        );
    }

    mod http {
        use super::*;
        use crate::self_hosted::test_server::{requests, serve_requests};

        const LIST: &str = "/users/owner/souvenirs";

        fn query() -> Vec<(&'static str, String)> {
            vec![("take", "12".into()), ("skip", "0".into())]
        }

        fn signed_in() -> Options {
            Options::default()
        }

        #[test]
        fn an_empty_server_page_reads_official_and_its_writes_stay_there() {
            let (official, official_log) = serve_requests(|r| match r.path.as_str() {
                p if p.starts_with("/users/owner-e/souvenirs?") => (
                    200,
                    r#"{"items":[{"id":"off-1"}],"hiddenReason":null}"#.into(),
                ),
                _ => (200, "{}".into()),
            });
            let (server, server_log) =
                serve_requests(|_| (200, r#"{"items":[],"hiddenReason":null}"#.into()));
            let api = HydraApi::for_tests(&official, "viewer-e");
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                let page = list(
                    &api,
                    "owner-e",
                    "/users/owner-e/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
                .expect("list");
                assert_eq!(page["items"][0]["id"], "off-1");
                api.post(
                    "/users/owner-e/souvenirs/off-1/like",
                    &Value::Null,
                    Options::default(),
                )
                .expect("like");
            });
            let server_paths: Vec<String> =
                requests(&server_log).into_iter().map(|r| r.path).collect();
            assert_eq!(server_paths.len(), 1, "{server_paths:?}");
            assert!(server_paths[0].starts_with("/users/owner-e/souvenirs?"));
            let official = requests(&official_log);
            assert_eq!(official.len(), 2);
            assert_eq!(official[1].method, "POST");
            assert_eq!(official[1].path, "/users/owner-e/souvenirs/off-1/like");
        }

        #[test]
        fn a_server_page_with_souvenirs_keeps_them_and_their_writes_on_the_server() {
            let (official, official_log) = serve_requests(|_| (200, "{}".into()));
            let (server, server_log) = serve_requests(|r| match r.method.as_str() {
                "GET" => (
                    200,
                    r#"{"items":[{"id":"srv-1"}],"hiddenReason":null}"#.into(),
                ),
                _ => (200, "{}".into()),
            });
            let api = HydraApi::for_tests(&official, "viewer-s");
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                let page = list(
                    &api,
                    "owner-s",
                    "/users/owner-s/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
                .expect("list");
                assert_eq!(page["items"][0]["id"], "srv-1");
                api.delete("/profile/souvenirs/srv-1", Options::default())
                    .expect("delete");
                // the next page asks the server again
                list(
                    &api,
                    "owner-s",
                    "/users/owner-s/souvenirs",
                    &query(),
                    signed_in(),
                    12,
                )
                .expect("page 2");
            });
            assert!(requests(&official_log).is_empty());
            let server = requests(&server_log);
            assert_eq!(server.len(), 3);
            assert_eq!(server[1].method, "DELETE");
            assert_eq!(server[1].path, "/profile/souvenirs/srv-1");
        }

        #[test]
        fn a_hidden_server_tab_shows_officials_souvenirs_only_when_it_has_some() {
            let (server, _) = serve_requests(|_| {
                (
                    200,
                    r#"{"items":[],"hiddenReason":"PRIVATE","isMember":true}"#.into(),
                )
            });
            let (empty, _) =
                serve_requests(|_| (200, r#"{"items":[],"hiddenReason":null}"#.into()));
            let api = HydraApi::for_tests(&empty, "viewer-h");
            let page = with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                list(
                    &api,
                    "owner-h",
                    "/users/owner-h/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
            })
            .expect("list");
            assert_eq!(page["hiddenReason"], "PRIVATE");
            let (full, _) =
                serve_requests(|_| (200, r#"{"items":[{"id":"o"}],"hiddenReason":null}"#.into()));
            let api = HydraApi::for_tests(&full, "viewer-h2");
            let page = with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                list(
                    &api,
                    "owner-h2",
                    "/users/owner-h2/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
            })
            .expect("list");
            assert_eq!(page["items"][0]["id"], "o");
        }

        #[test]
        fn signed_out_and_a_server_without_souvenirs_read_official_only() {
            let (official, official_log) =
                serve_requests(|_| (200, r#"{"items":[],"hiddenReason":null}"#.into()));
            let (server, server_log) = serve_requests(|_| (200, "{}".into()));
            let api = HydraApi::for_tests(&official, "viewer-o");
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                list(&api, "owner-o", LIST, &query(), Options::public(), 0).expect("public");
            });
            with_test_state(test_server::server_state(&server, &["cloud-saves"]), || {
                list(&api, "owner-o", LIST, &query(), signed_in(), 0).expect("no souvenirs");
            });
            assert!(requests(&server_log).is_empty());
            assert_eq!(requests(&official_log).len(), 2);
        }

        fn body() -> Value {
            json!({
                "id": "remote-1",
                "achievements": [{ "name": "A", "unlockTime": 1 }],
                "souvenirs": [{ "clientId": "c1", "capturedAt": 1, "achievementNames": ["A"], "imageKey": "k" }],
            })
        }

        fn sync_options() -> Options {
            Options {
                needs_auth: true,
                timeout: Some(Duration::from_secs(5)),
            }
        }

        #[test]
        fn a_souvenir_goes_to_the_server_with_game_keys_and_official_gets_the_unlocks() {
            let (official, official_log) = serve_requests(|_| {
                (
                    200,
                    r#"{"shop":"steam","objectId":"9","achievements":[{"name":"A"}]}"#.into(),
                )
            });
            let (server, server_log) = serve_requests(|_| {
                (200, r#"{"shop":"steam","objectId":"9","achievements":[{"name":"S"}],"souvenirs":[{"clientId":"c1","id":"s-1"}]}"#.into())
            });
            let api = HydraApi::for_tests(&official, "uploader-1");
            let answer = with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                synchronize(&api, api.db(), "steam:9", &body(), sync_options())
            })
            .expect("sync");
            let official = requests(&official_log);
            assert_eq!(official.len(), 1);
            assert_eq!(official[0].method, "PUT");
            assert_eq!(
                official[0].body,
                json!({ "id": "remote-1", "achievements": [{ "name": "A", "unlockTime": 1 }] })
            );
            let server = requests(&server_log);
            assert_eq!(server.len(), 1);
            assert_eq!(server[0].body["objectId"], "9");
            assert_eq!(server[0].body["shop"], "steam");
            // unknown here (no game record): left out, the server keeps its own
            assert!(server[0].body.get("hasActiveSteamImport").is_none());
            assert_eq!(server[0].body["souvenirs"], body()["souvenirs"]);
            assert_eq!(answer["achievements"], json!([{ "name": "A" }]));
            assert_eq!(answer["souvenirs"][0]["id"], "s-1");
        }

        #[test]
        fn an_official_failure_does_not_fail_the_souvenir() {
            let (official, _) = serve_requests(|_| (500, "{}".into()));
            let (server, _) = serve_requests(|_| {
                (200, r#"{"shop":"steam","objectId":"9","achievements":[{"name":"S"}],"souvenirs":[{"clientId":"c1","id":"s-2"}]}"#.into())
            });
            let api = HydraApi::for_tests(&official, "uploader-2");
            let answer = with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                synchronize(&api, api.db(), "steam:9", &body(), sync_options())
            })
            .expect("sync");
            assert_eq!(answer["souvenirs"][0]["id"], "s-2");
            assert!(answer.get("achievements").is_none());
        }

        #[test]
        fn without_the_server_the_upload_is_held_or_paused_and_nothing_is_sent() {
            let (official, official_log) = serve_requests(|_| (200, "{}".into()));
            let (server, server_log) = serve_requests(|_| (200, "{}".into()));
            let api = HydraApi::for_tests(&official, "uploader-3");
            let unknown = State {
                url: Some(server.clone()),
                capabilities: None,
            };
            with_test_state(unknown, || {
                let held = synchronize(&api, api.db(), "steam:9", &body(), sync_options());
                assert!(matches!(held, Err(ApiError::Network(_))), "{held:?}");
                let held = authorize(&api, api.db(), &json!({}));
                assert!(matches!(held, Err(ApiError::Network(_))), "{held:?}");
            });
            with_test_state(test_server::server_state(&server, &["cloud-saves"]), || {
                let paused = authorize(&api, api.db(), &json!({}));
                match paused {
                    Err(ApiError::Status {
                        status: 403,
                        body: Some(body),
                    }) => {
                        assert_eq!(body["code"], SOUVENIR_SUBSCRIPTION_ERROR_CODE)
                    }
                    other => panic!("{other:?}"),
                }
            });
            assert!(requests(&official_log).is_empty());
            assert!(requests(&server_log).is_empty());
        }

        #[test]
        fn the_presign_and_a_recovery_put_follow_the_host() {
            let (official, official_log) = serve_requests(|_| (200, "{}".into()));
            let (server, server_log) = serve_requests(|_| (200, "{}".into()));
            let api = HydraApi::for_tests(&official, "uploader-4");
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                authorize(&api, api.db(), &json!({ "clientId": "c" })).expect("presign");
                synchronize(
                    &api,
                    api.db(),
                    "steam:9",
                    &without_souvenirs(&body()),
                    sync_options(),
                )
                .expect("recovery");
            });
            let server = requests(&server_log);
            assert_eq!(server.len(), 1);
            assert_eq!(server[0].path, PRESIGN_PATH);
            let official = requests(&official_log);
            assert_eq!(official.len(), 1);
            assert_eq!(official[0].path, SYNC_PATH);
        }

        #[test]
        fn the_visibility_is_sent_once_per_value_and_again_after_an_error() {
            use std::sync::atomic::{AtomicBool, Ordering};
            let failing = Arc::new(AtomicBool::new(false));
            let fail = failing.clone();
            let (official, official_log) = serve_requests(|_| (200, "{}".into()));
            let (server, server_log) = serve_requests(move |_| {
                if fail.load(Ordering::SeqCst) {
                    (500, "{}".into())
                } else {
                    (200, "{}".into())
                }
            });
            let api = HydraApi::for_tests(&official, "vis-1");
            let public = json!({ "id": "vis-1", "souvenirsVisibility": "PUBLIC" });
            let private = json!({ "id": "vis-1", "souvenirsVisibility": "PRIVATE" });
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                assert!(mirror_now(&api, &public));
                assert!(!mirror_now(&api, &public));
                failing.store(true, Ordering::SeqCst);
                assert!(!mirror_now(&api, &private));
                failing.store(false, Ordering::SeqCst);
                assert!(mirror_now(&api, &private));
            });
            assert!(requests(&official_log).is_empty());
            let sent = requests(&server_log);
            assert_eq!(sent.len(), 3);
            assert!(
                sent.iter()
                    .all(|r| r.method == "PATCH" && r.path == VISIBILITY_PATH)
            );
            assert_eq!(sent[2].body, json!({ "visibility": "PRIVATE" }));
        }

        #[test]
        fn a_souvenir_reserved_at_one_host_is_reserved_again_when_the_host_changed() {
            let (official, official_log) = serve_requests(|_| (200, "{}".into()));
            let (server, server_log) =
                serve_requests(|_| (200, r#"{"imageKey":"srv/k","presignedUrl":"x"}"#.into()));
            let api = HydraApi::for_tests(&official, "uploader-5");
            let reserve = json!({ "clientId": "c-moved" });
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                authorize(&api, api.db(), &reserve).expect("presign");
            });
            let mut synced = body();
            synced["souvenirs"][0]["clientId"] = json!("c-moved");
            // the server removed meanwhile, or another one set up
            let (other, other_log) = serve_requests(|_| (200, "{}".into()));
            for state in [
                State::default(),
                test_server::server_state(&other, TAKES_THEM),
            ] {
                let moved = with_test_state(state, || {
                    synchronize(&api, api.db(), "steam:9", &synced, sync_options())
                });
                let error = crate::souvenir_worker::SouvenirError::Http(moved.expect_err("moved"));
                let failure = crate::souvenir_worker::policy::failure(
                    &error,
                    "c-moved",
                    crate::souvenir_worker::policy::Stage::Synchronization,
                );
                assert_eq!(
                    failure.action,
                    crate::souvenir_worker::policy::Action::ReauthorizeSameId
                );
            }
            assert!(requests(&official_log).is_empty());
            assert!(requests(&other_log).is_empty());
            assert_eq!(requests(&server_log).len(), 1);
        }

        #[test]
        fn a_later_page_of_a_server_list_never_comes_from_official() {
            let (official, official_log) =
                serve_requests(|_| (200, r#"{"items":[{"id":"off-x"}]}"#.into()));
            use std::sync::atomic::{AtomicBool, Ordering};
            let down = Arc::new(AtomicBool::new(false));
            let flag = down.clone();
            let (server, _) = serve_requests(move |_| {
                if flag.load(Ordering::SeqCst) {
                    (500, "{}".into())
                } else {
                    (200, r#"{"items":[{"id":"srv-p1"}]}"#.into())
                }
            });
            let api = HydraApi::for_tests(&official, "viewer-k");
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                list(
                    &api,
                    "owner-k",
                    "/users/owner-k/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
                .expect("page 1");
                down.store(true, Ordering::SeqCst);
                let page2 = list(
                    &api,
                    "owner-k",
                    "/users/owner-k/souvenirs",
                    &query(),
                    signed_in(),
                    12,
                );
                assert!(page2.is_err(), "{page2:?}");
            });
            assert!(requests(&official_log).is_empty());
        }

        #[test]
        fn an_empty_server_page_with_official_failing_is_an_error() {
            let (official, _) = serve_requests(|_| (500, "{}".into()));
            let (server, _) =
                serve_requests(|_| (200, r#"{"items":[],"hiddenReason":null}"#.into()));
            let api = HydraApi::for_tests(&official, "viewer-f");
            let page = with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                list(
                    &api,
                    "owner-f",
                    "/users/owner-f/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
            });
            assert!(page.is_err(), "{page:?}");
        }

        #[test]
        fn officials_page_read_while_the_server_lacks_souvenirs_keeps_its_writes() {
            let (official, official_log) =
                serve_requests(|_| (200, r#"{"items":[{"id":"off-early"}]}"#.into()));
            let (server, server_log) = serve_requests(|_| (200, "{}".into()));
            let api = HydraApi::for_tests(&official, "viewer-l");
            with_test_state(test_server::server_state(&server, &["cloud-saves"]), || {
                list(
                    &api,
                    "owner-l",
                    "/users/owner-l/souvenirs",
                    &query(),
                    signed_in(),
                    0,
                )
                .expect("list");
            });
            // the server now takes souvenirs: the one official listed stays
            // official's
            with_test_state(test_server::server_state(&server, TAKES_THEM), || {
                api.delete("/profile/souvenirs/off-early", Options::default())
                    .expect("delete");
            });
            assert!(requests(&server_log).is_empty());
            let official = requests(&official_log);
            assert_eq!(official.last().map(|r| r.method.as_str()), Some("DELETE"));
        }
    }
}
