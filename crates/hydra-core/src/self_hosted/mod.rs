//! Fork: the self-hosted cloud server (GameOneDev/hydra-server), which
//! stands in for Hydra Cloud's storage features: cloud saves, emulation
//! saves, download sources, custom artwork, banners, achievements and
//! souvenirs, playtime, hidden games, HD screenshots.
//!
//! - [`url`]: the `selfHostedCloudUrl` preference (the same key as the v4
//!   fork; the v5 import copies it).
//! - [`probe`]: `/health` and `/capabilities`, every [`MONITOR_INTERVAL`]
//!   and whenever the URL changes or the user asks.
//! - [`router`]: which host answers each request (`api.rs` asks it once per
//!   call; a 401 from the server never signs the user out).
//! - [`subscription`]: the synthetic subscription `/profile/me` carries
//!   while a server is set up, so upstream's subscription gates open, and
//!   the real one beside it for the features only official Hydra provides
//!   ([`subscription_gates`] lists both kinds).
//!
//! - [`achievements`]: the server's unlocks, souvenir images and combined
//!   view read back on a game's page.
//! - [`admin`]: the account's admin role on the server and the admin
//!   panel's one-time sign-in link (and its webview's policy).
//! - [`artwork`]: the custom artwork the server keeps, read back into the
//!   own library and onto profiles.
//! - [`banner`]: the profile banner on the server without a real
//!   subscription.
//! - [`cloud_saves`]: which v2 cloud saves the server stores, by shop.
//! - [`compat`]: what the launcher and the server need of each other: the
//!   features held back on a server too old for launcher 5.x, and all of
//!   them for a launcher older than the server's minimum ([`Mismatch`]).
//! - [`download_sources`]: sources synced from the server get official
//!   Hydra's ids.
//! - [`hidden_games`]: the server's list of hidden games follows the
//!   official visibility.
//! - [`hd_screenshots`]: the 1080p copies of screenshots taken at 720p,
//!   and the copies in front of screenshot reads.
//! - [`mirror`]: the server's copies of the achievement writes (syncs,
//!   resets, Steam and Epic unlocks, game links).
//! - [`playtime`]: the playtime copy and untracked session time (the
//!   server's play heatmap).
//! - [`profile`]: a profile's server banner, member mark and achievement
//!   sum.
//! - [`souvenirs`]: souvenir uploads, lists and writes on the server, and
//!   their gate.
//!
//! The state is process-wide: both `HydraApi` instances route by it.

pub mod achievements;
pub mod admin;
pub mod artwork;
pub mod banner;
pub mod cloud_saves;
pub mod compat;
pub mod download_sources;
pub mod hd_screenshots;
pub mod hidden_games;
pub mod mirror;
pub mod playtime;
pub mod probe;
pub mod profile;
pub mod router;
pub mod souvenirs;
pub mod subscription;
pub mod subscription_gates;
#[cfg(test)]
pub(crate) mod test_server;
pub mod url;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::time::Duration;

use hydra_db::{Db, keys};
use serde_json::{Map, Value};

pub use compat::Mismatch;

/// The preference that holds the server URL.
pub const URL_PREFERENCE: &str = "selfHostedCloudUrl";
/// How often the server is probed again.
pub const MONITOR_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// How long a request for the server waits for its first probe.
pub const FIRST_PROBE_WAIT: Duration = Duration::from_secs(12);
/// After a failed probe the monitor tries again this soon, doubling up to
/// [`MONITOR_INTERVAL`]: a server that was unreachable for a moment (Hydra
/// started before the network, a wake from sleep) isn't off for 10 minutes.
const RETRY_INTERVAL: Duration = Duration::from_secs(15);

/// What a server said it offers, and which URL said it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capabilities {
    pub url: String,
    pub version: Option<String>,
    pub features: BTreeSet<String>,
    /// What it asks of launchers (`/capabilities`' `launcher`).
    pub launcher: Option<compat::LauncherRequirement>,
}

/// The configured server and what it offers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub url: Option<String>,
    pub capabilities: Option<Capabilities>,
}

impl State {
    pub fn is_enabled(&self) -> bool {
        self.url.is_some()
    }

    /// The capabilities describe the server requests go to now.
    pub fn has_capabilities(&self) -> bool {
        matches!((&self.url, &self.capabilities), (Some(url), Some(caps)) if caps.url == *url)
    }

    /// Without a server, official Hydra offers everything. With one, only
    /// what it advertised (fails closed until it answers), not a feature it
    /// is too old for, and nothing while this launcher is too old for it
    /// ([`compat`]).
    pub fn supports(&self, feature: &str) -> bool {
        if self.url.is_none() {
            return true;
        }
        self.has_capabilities()
            && !self.client_blocked()
            && self.capabilities.as_ref().is_some_and(|caps| {
                caps.features.contains(feature) && !compat::is_held_back(&caps.features, feature)
            })
    }

    /// The features the server offers for real ([`compat::usable`]):
    /// nothing before its answer, or without a server.
    pub fn usable_features(&self) -> BTreeSet<String> {
        match &self.capabilities {
            Some(_) if self.client_blocked() => BTreeSet::new(),
            Some(caps) if self.has_capabilities() => compat::usable(&caps.features),
            _ => BTreeSet::new(),
        }
    }

    /// The features the server advertised but is too old for
    /// ([`compat::outdated`]): none before its answer, or without a server.
    pub fn outdated_features(&self) -> Vec<&'static str> {
        match &self.capabilities {
            Some(caps) if self.has_capabilities() => compat::outdated(&caps.features),
            _ => Vec::new(),
        }
    }

    /// The server's answer says this launcher is older than its minimum
    /// ([`compat::client_too_old`]): every feature is held back, and the
    /// router refuses the server's requests.
    pub fn client_blocked(&self) -> bool {
        self.client_blocked_at(crate::config::app_version())
    }

    pub(crate) fn client_blocked_at(&self, client: &str) -> bool {
        match &self.capabilities {
            Some(caps) if self.has_capabilities() => {
                compat::client_too_old(caps.launcher.as_ref(), client).is_some()
            }
            _ => false,
        }
    }

    /// What this launcher and the server don't agree on
    /// ([`compat::mismatches`]): none before its answer, or without a
    /// server.
    pub fn mismatches(&self) -> Vec<Mismatch> {
        match &self.capabilities {
            Some(caps) if self.has_capabilities() => compat::mismatches(
                &caps.features,
                caps.launcher.as_ref(),
                crate::config::app_version(),
            ),
            _ => Vec::new(),
        }
    }
}

/// The server's reachability, for the status pill and the settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerState {
    /// No server: everything runs against official Hydra.
    Disabled,
    /// A probe is out and nothing is known yet.
    Checking,
    Online,
    /// It answered as a working server, but is too old for some of the
    /// features it advertised ([`Mismatch::ServerTooOld`]): those stay off,
    /// the rest work.
    Outdated,
    /// It answered as a working server, but this launcher is older than its
    /// minimum ([`Mismatch::ClientTooOld`]): every self-hosted feature stays
    /// off until Hydra is updated.
    ClientOutdated,
    /// It answered, but not as a working server (old, unhealthy, or not a
    /// Hydra server): before its first good answer the features gated on it
    /// stay off; after one, they keep what it said last.
    Degraded,
    /// Nothing answered.
    Offline,
}

/// The last known status of the configured server.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub url: Option<String>,
    pub state: ServerState,
    pub latency_ms: Option<u64>,
    pub version: Option<String>,
    /// The features it offers for real ([`compat::usable`]).
    pub features: Vec<String>,
    /// What this launcher and the server don't agree on
    /// ([`compat::mismatches`]), from what the router goes by.
    pub mismatches: Vec<Mismatch>,
    pub error: Option<String>,
    /// Unix ms of the last finished probe.
    pub checked_at: Option<i64>,
}

impl Status {
    pub fn disabled() -> Status {
        Status {
            url: None,
            state: ServerState::Disabled,
            latency_ms: None,
            version: None,
            features: Vec::new(),
            mismatches: Vec::new(),
            error: None,
            checked_at: None,
        }
    }

    /// The features the server is too old for (none when it isn't).
    pub fn outdated(&self) -> &[String] {
        self.mismatches
            .iter()
            .find_map(|m| match m {
                Mismatch::ServerTooOld { features, .. } => Some(features.as_slice()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn checking(url: &str) -> Status {
        Status {
            url: Some(url.to_string()),
            state: ServerState::Checking,
            ..Status::disabled()
        }
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;

struct Global {
    state: RwLock<State>,
    status: RwLock<Status>,
    /// The URL whose first probe has finished (either way), for requests
    /// that wait on it.
    settled: (Mutex<Option<String>>, Condvar),
    /// Probes overlap (the monitor, a re-check, a URL change) and come back
    /// in any order: an older answer never replaces a newer one.
    sequence: AtomicU64,
    applied: AtomicU64,
    listeners: Mutex<Vec<Listener>>,
    monitor: Mutex<Option<mpsc::Sender<()>>>,
    started: AtomicBool,
    /// When a refused request last asked for a probe (ms), to space them.
    last_nudge: AtomicI64,
}

fn global() -> &'static Global {
    static GLOBAL: std::sync::OnceLock<Global> = std::sync::OnceLock::new();
    GLOBAL.get_or_init(|| Global {
        state: RwLock::new(State::default()),
        status: RwLock::new(Status::disabled()),
        settled: (Mutex::new(None), Condvar::new()),
        sequence: AtomicU64::new(0),
        applied: AtomicU64::new(0),
        listeners: Mutex::new(Vec::new()),
        monitor: Mutex::new(None),
        started: AtomicBool::new(false),
        last_nudge: AtomicI64::new(0),
    })
}

#[cfg(test)]
thread_local! {
    /// A test's own state, so tests running in parallel don't share one.
    static TEST_STATE: std::cell::RefCell<Option<State>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` with `state` as this thread's state (tests only).
#[cfg(test)]
pub(crate) fn with_test_state<R>(state: State, f: impl FnOnce() -> R) -> R {
    TEST_STATE.with(|slot| *slot.borrow_mut() = Some(state));
    let result = f();
    TEST_STATE.with(|slot| *slot.borrow_mut() = None);
    result
}

#[cfg(test)]
thread_local! {
    static TEST_STATUS_ERROR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with this thread's status saying the server's last probe failed
/// (tests only).
#[cfg(test)]
pub(crate) fn with_test_status_error<R>(f: impl FnOnce() -> R) -> R {
    TEST_STATUS_ERROR.with(|slot| slot.set(true));
    let result = f();
    TEST_STATUS_ERROR.with(|slot| slot.set(false));
    result
}

/// A snapshot of the state.
pub fn state() -> State {
    #[cfg(test)]
    if let Some(state) = TEST_STATE.with(|slot| slot.borrow().clone()) {
        return state;
    }
    global()
        .state
        .read()
        .map(|state| state.clone())
        .unwrap_or_default()
}

pub fn status() -> Status {
    #[cfg(test)]
    if TEST_STATUS_ERROR.with(std::cell::Cell::get) {
        return Status {
            error: Some("down (test)".into()),
            ..Status::disabled()
        };
    }
    global()
        .status
        .read()
        .map(|status| status.clone())
        .unwrap_or_else(|_| Status::disabled())
}

/// The configured server's URL.
pub fn url() -> Option<String> {
    state().url
}

pub fn is_enabled() -> bool {
    state().is_enabled()
}

/// See [`State::supports`]. True with no server: a fork call that only
/// makes sense against the server checks [`offers`] instead.
pub fn supports(feature: &str) -> bool {
    state().supports(feature)
}

/// A server is set up and advertises `feature`: the gate for the fork's own
/// calls to the server (mirrors, read-backs, the fork-only pages). Doesn't
/// wait: see [`offers_after_probe`] on worker threads.
pub fn offers(feature: &str) -> bool {
    let state = state();
    state.is_enabled() && state.supports(feature)
}

/// [`offers`], after waiting for the current server's first probe (up to
/// 12 s), so a call made at startup isn't skipped only because the server
/// hasn't answered yet. Worker threads only.
pub fn offers_after_probe(feature: &str) -> bool {
    if !is_enabled() {
        return false;
    }
    wait_for_first_probe();
    offers(feature)
}

/// [`offers_after_probe`], unless the server's last probe failed: the
/// fork's optional reads on the way to a page (profile fills, read-backs)
/// skip a server known to be down instead of holding the page for their
/// timeouts. Worker threads only.
pub fn offers_answering(feature: &str) -> bool {
    if !offers_after_probe(feature) {
        return false;
    }
    // a skipped read is a request the server didn't get: ask whether it's
    // back, as a refused request does
    if status().error.is_some() {
        nudge();
        return false;
    }
    true
}

/// See [`State::outdated_features`].
pub fn outdated() -> Vec<&'static str> {
    state().outdated_features()
}

/// See [`State::has_capabilities`].
pub fn has_capabilities() -> bool {
    state().has_capabilities()
}

/// Called (on any thread) whenever the URL, the status or the capabilities
/// change.
pub fn on_change(listener: impl Fn() + Send + Sync + 'static) {
    if let Ok(mut listeners) = global().listeners.lock() {
        listeners.push(Arc::new(listener));
    }
}

fn notify() {
    let listeners: Vec<Listener> = global()
        .listeners
        .lock()
        .map(|listeners| listeners.clone())
        .unwrap_or_default();
    for listener in listeners {
        listener();
    }
}

fn set_status(status: Status) {
    if let Ok(mut current) = global().status.write() {
        *current = status;
    }
    notify();
}

/// Reads the configured server and starts probing it (once per process).
pub fn init(db: &Db) {
    let url = db
        .get::<Value>(keys::USER_PREFERENCES)
        .as_ref()
        .and_then(url::from_preferences);
    apply_url(url);
    start_monitor();
}

/// Saves a new server URL (`None` or blank: no server) and probes it. An
/// URL that isn't http(s) is refused (`INVALID_URL`) and nothing changes.
pub fn set_url(db: &Db, raw: Option<&str>) -> Result<Option<String>, String> {
    let url = raw.and_then(url::normalize);
    if let Some(url) = &url
        && !url::is_valid(url)
    {
        return Err("INVALID_URL".into());
    }
    let mut prefs: Map<String, Value> = db.get(keys::USER_PREFERENCES).unwrap_or_default();
    prefs.insert(
        URL_PREFERENCE.into(),
        url.clone().map(Value::String).unwrap_or(Value::Null),
    );
    db.put(keys::USER_PREFERENCES, &prefs)
        .map_err(|error| error.to_string())?;
    if url.is_none() {
        strip_stored_subscription(db);
    }
    apply_url(url.clone());
    Ok(url)
}

/// The server is gone: the stored user loses the synthetic subscription now,
/// not only once `/profile/me` is fetched again (that can fail, and the
/// readers that parse `expiresAt` themselves would keep seeing it).
fn strip_stored_subscription(db: &Db) {
    let stored = db
        .get_in::<String>(keys::LOCAL_STORAGE, "userDetails")
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(mut user) = stored
        && subscription::strip(&mut user)
        && let Err(error) = db.put_in(keys::LOCAL_STORAGE, "userDetails", &user.to_string())
    {
        log::error!("self-hosted: couldn't update the stored user: {error}");
    }
    if let Some(mut user) = db.get::<Value>(keys::USER)
        && subscription::strip(&mut user)
        && let Err(error) = db.put(keys::USER, &user)
    {
        log::error!("self-hosted: couldn't update the stored user: {error}");
    }
}

/// Points the router at `url`. Capabilities read from another URL go at
/// once; the status says checking until the probe answers.
fn apply_url(url: Option<String>) {
    let changed = {
        let Ok(mut state) = global().state.write() else {
            return;
        };
        let changed = state.url != url;
        state.url = url.clone();
        if !state.has_capabilities() {
            state.capabilities = None;
        }
        changed
    };
    match &url {
        None => set_status(Status::disabled()),
        Some(url) if changed || status().url.as_deref() != Some(url) => {
            set_status(Status::checking(url))
        }
        Some(_) => {}
    }
    if changed {
        souvenirs::forget();
        log::info!(
            "self-hosted: server {}",
            if url.is_some() { "set" } else { "removed" }
        );
    }
    refresh_soon();
}

/// Asks the monitor for a probe now (the settings page's re-check).
pub fn refresh_soon() {
    let sender = global().monitor.lock().ok().and_then(|slot| slot.clone());
    // no monitor (tests, or before init): nothing probes
    if let Some(sender) = sender {
        let _ = sender.send(());
    }
}

fn start_monitor() {
    if global().started.swap(true, Ordering::SeqCst) {
        return;
    }
    let (sender, receiver) = mpsc::channel::<()>();
    if let Ok(mut slot) = global().monitor.lock() {
        *slot = Some(sender);
    }
    let spawned = std::thread::Builder::new()
        .name("self-hosted monitor".into())
        .spawn(move || {
            let client = probe::client();
            let mut failures = 0u32;
            // the server the failures count for: a new URL starts over
            let mut failing: Option<String> = None;
            loop {
                refresh(&client);
                let snapshot = state();
                if snapshot.url != failing {
                    failures = 0;
                    failing = snapshot.url.clone();
                }
                // the last probe failed (a failed probe keeps the last known
                // capabilities, so they don't say it)
                let failed = status().error.is_some();
                failures = if !snapshot.is_enabled() || !failed {
                    0
                } else {
                    failures.saturating_add(1)
                };
                match receiver.recv_timeout(next_probe_in(failures)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {
                        // a burst of requests is one probe
                        while receiver.try_recv().is_ok() {}
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
    if let Err(error) = spawned {
        log::error!("self-hosted: couldn't start the monitor: {error}");
    }
}

/// How long the monitor waits before the next probe, after `failures`
/// failed probes in a row.
fn next_probe_in(failures: u32) -> Duration {
    if failures == 0 {
        return MONITOR_INTERVAL;
    }
    RETRY_INTERVAL
        .saturating_mul(1 << (failures - 1).min(10))
        .min(MONITOR_INTERVAL)
}

/// A request was refused while the server's state is unknown (its last
/// probe failed): probe again now, at most once per [`RETRY_INTERVAL`].
fn nudge() {
    let now = chrono::Utc::now().timestamp_millis();
    let last = global().last_nudge.load(Ordering::SeqCst);
    let spacing = RETRY_INTERVAL.as_millis() as i64;
    if now - last >= spacing
        && global()
            .last_nudge
            .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        refresh_soon();
    }
}

/// Probes the configured server and applies the answer (blocking).
pub fn refresh(client: &reqwest::blocking::Client) {
    let Some(url) = global().state.read().ok().and_then(|s| s.url.clone()) else {
        set_status(Status::disabled());
        settle(None);
        return;
    };
    let sequence = global().sequence.fetch_add(1, Ordering::SeqCst) + 1;
    let probe = probe::probe(client, &url);
    // the URL changed meanwhile: this answer is about another server
    if global()
        .state
        .read()
        .ok()
        .and_then(|s| s.url.clone())
        .as_deref()
        != Some(&url)
    {
        return;
    }
    if sequence < global().applied.load(Ordering::SeqCst) {
        return;
    }
    global().applied.store(sequence, Ordering::SeqCst);
    // the status says what the router goes by: after a failed probe, what
    // the same server said last
    let (usable, mismatches) = match global().state.write() {
        Ok(mut state) => {
            state.capabilities = next_capabilities(state.capabilities.take(), &url, &probe);
            (state.usable_features(), state.mismatches())
        }
        Err(_) => (BTreeSet::new(), Vec::new()),
    };
    match &probe.error {
        None => {
            log::info!(
                "self-hosted: server {} {} ({} ms): {}",
                probe.name.as_deref().unwrap_or("unknown"),
                probe.version.as_deref().unwrap_or("unknown version"),
                probe.latency_ms.unwrap_or_default(),
                probe.features.join(", ")
            );
            if !mismatches.is_empty() {
                let client = crate::config::app_version();
                let found: Vec<String> = mismatches.iter().map(|m| m.describe(client)).collect();
                log::warn!(
                    "self-hosted: launcher {client} and server {} don't match: {}",
                    probe.version.as_deref().unwrap_or("of unknown version"),
                    found.join("; ")
                );
            }
        }
        Some(error) => {
            log::error!(
                "self-hosted: server probe failed (its last known features stay as they were): {error}"
            )
        }
    }
    set_status(Status {
        url: Some(url.clone()),
        state: state_after_probe(probe.state(), &mismatches),
        latency_ms: probe.latency_ms,
        version: probe.version.clone(),
        features: usable.into_iter().collect(),
        mismatches,
        error: probe.error.clone(),
        checked_at: Some(chrono::Utc::now().timestamp_millis()),
    });
    settle(Some(url));
}

/// The status a probe's `state` makes with the `mismatches`: a working
/// server this launcher is too old for is [`ServerState::ClientOutdated`]
/// (everything is off), one too old for some features
/// [`ServerState::Outdated`]; a recommendation changes nothing.
pub(crate) fn state_after_probe(state: ServerState, mismatches: &[Mismatch]) -> ServerState {
    if state != ServerState::Online {
        return state;
    }
    if mismatches
        .iter()
        .any(|m| matches!(m, Mismatch::ClientTooOld { .. }))
    {
        ServerState::ClientOutdated
    } else if mismatches
        .iter()
        .any(|m| matches!(m, Mismatch::ServerTooOld { .. }))
    {
        ServerState::Outdated
    } else {
        state
    }
}

/// What a probe of `url` leaves the router with. A failed probe keeps what
/// the same server said last (v4 did too): a short outage or a slow answer
/// then fails the server's requests instead of switching its features off
/// and back on (the souvenir, cloud-save and emulation gates would flap, and
/// uploads would be counted as failures or held). Nothing is kept from
/// another URL, and nothing is known before the first answer.
fn next_capabilities(
    current: Option<Capabilities>,
    url: &str,
    probe: &probe::Probe,
) -> Option<Capabilities> {
    if probe.error.is_none() {
        return Some(Capabilities {
            url: url.to_string(),
            version: probe.version.clone(),
            features: probe.features.iter().cloned().collect(),
            launcher: probe.launcher.clone(),
        });
    }
    current.filter(|caps| caps.url == url)
}

fn settle(url: Option<String>) {
    let (lock, condvar) = &global().settled;
    if let Ok(mut settled) = lock.lock() {
        *settled = url;
        condvar.notify_all();
    }
}

/// Waits (up to [`FIRST_PROBE_WAIT`]) for the first probe of the current
/// server, so a request made at startup isn't refused only because the
/// server hasn't answered yet. Worker threads only.
pub(crate) fn wait_for_first_probe() {
    let Some(url) = url() else { return };
    if state().has_capabilities() || !global().started.load(Ordering::SeqCst) {
        return;
    }
    let (lock, condvar) = &global().settled;
    let Ok(guard) = lock.lock() else { return };
    let _ = condvar.wait_timeout_while(guard, FIRST_PROBE_WAIT, |settled| {
        settled.as_deref() != Some(url.as_str())
    });
}

/// Probes `raw` without touching the configured server: the settings page's
/// "Test connection" (blocking).
pub fn test_url(raw: &str) -> probe::Probe {
    let Some(url) = url::normalize(raw) else {
        return probe::Probe::unprobable("EMPTY_URL");
    };
    if !url::is_valid(&url) {
        return probe::Probe::unprobable("INVALID_URL");
    }
    probe::probe(&probe::client(), &url)
}

/// `DELETE /profile/download-sources` for one source (`id`) or all of them.
/// v5 sends the local id, which for a source added on this device is
/// official Hydra's catalogue id; the server keeps its own ids, so while one
/// is set up the request also carries the source's URL (read it before the
/// local record is deleted).
pub fn download_sources_delete_path(db: &Db, id: Option<&str>) -> String {
    let encode =
        |value: &str| ::url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
    let mut query = format!("all={}", id.is_none());
    if let Some(id) = id {
        query.push_str(&format!("&downloadSourceId={}", encode(id)));
        let source_url = is_enabled()
            .then(|| db.get_in::<Value>(keys::DOWNLOAD_SOURCES, id))
            .flatten()
            .and_then(|source| source.get("url")?.as_str().map(str::to_string));
        if let Some(source_url) = source_url {
            query.push_str(&format!("&url={}", encode(&source_url)));
        }
    }
    format!("/profile/download-sources?{query}")
}

/// Where one request goes (`api.rs`): the table, the forced host, and the
/// state, after the first probe when the table needs the server.
pub(crate) fn route_request(path: &str) -> router::Route {
    let mut snapshot = state();
    let explicit = router::forced_target();
    if snapshot.is_enabled()
        && !snapshot.has_capabilities()
        && explicit.is_none()
        && (router::is_server_path(path) || souvenirs::is_write_path(path))
    {
        wait_for_first_probe();
        snapshot = state();
    }
    // a souvenir write goes to the host that listed the souvenir
    let forced = match explicit {
        Some(target) => Some(target),
        None => match souvenirs::write_route(&snapshot, path) {
            souvenirs::WriteRoute::Table => None,
            souvenirs::WriteRoute::To(target) => Some(target),
            souvenirs::WriteRoute::Refuse => {
                return router::Route::Refused(
                    "a self-hosted server's souvenir, with no server that has it".into(),
                );
            }
        },
    };
    let route = router::route(&snapshot, path, forced);
    // the server's state is unknown (refused for lack of an answer), or its
    // last probe failed (the kept capabilities still route to it): probe
    // again soon, so a server that is back is seen as back
    let unknown = matches!(route, router::Route::Refused(_)) && !snapshot.has_capabilities();
    let failing = route.is_self_hosted() && status().error.is_some();
    if snapshot.is_enabled() && (unknown || failing) {
        nudge();
    }
    route
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_probe_is_retried_soon_then_less_often() {
        assert_eq!(next_probe_in(0), MONITOR_INTERVAL);
        assert_eq!(next_probe_in(1), RETRY_INTERVAL);
        assert_eq!(next_probe_in(2), RETRY_INTERVAL * 2);
        assert_eq!(next_probe_in(3), RETRY_INTERVAL * 4);
        assert_eq!(next_probe_in(6), Duration::from_secs(480));
        assert_eq!(next_probe_in(7), MONITOR_INTERVAL);
        assert_eq!(next_probe_in(u32::MAX), MONITOR_INTERVAL);
    }

    fn answered(features: &[&str]) -> probe::Probe {
        let mut probe = probe::Probe::unprobable("x");
        probe.error = None;
        probe.version = Some("5.0.1".into());
        probe.features = features.iter().map(|f| f.to_string()).collect();
        probe
    }

    #[test]
    fn a_failed_probe_keeps_what_the_same_server_said_last() {
        let url = "https://cloud.example.com";
        let first = next_capabilities(None, url, &answered(&["souvenirs"]));
        assert!(first.as_ref().unwrap().features.contains("souvenirs"));
        // the server is down for a moment: its features stay on
        let kept = next_capabilities(first.clone(), url, &probe::Probe::unprobable("timeout"));
        assert_eq!(kept, first);
        // it answers again, with less: the new answer wins
        let fewer = next_capabilities(kept, url, &answered(&[]));
        assert!(fewer.unwrap().features.is_empty());
        // another server's answer says nothing about this one
        let other = next_capabilities(
            first,
            "https://other.example.com",
            &probe::Probe::unprobable("x"),
        );
        assert_eq!(other, None);
        // never answered: nothing is known
        assert_eq!(
            next_capabilities(None, url, &probe::Probe::unprobable("x")),
            None
        );
    }

    #[test]
    fn offers_needs_a_server() {
        // no server: official Hydra "supports" everything, the server offers nothing
        with_test_state(State::default(), || {
            assert!(supports("souvenirs"));
            assert!(!offers("souvenirs"));
            assert!(!offers_after_probe("souvenirs"));
        });
        let url = "https://cloud.example.com".to_string();
        let with = |features: &[&str]| State {
            url: Some(url.clone()),
            capabilities: Some(Capabilities {
                url: url.clone(),
                version: None,
                features: features.iter().map(|f| f.to_string()).collect(),
                launcher: None,
            }),
        };
        with_test_state(with(&["souvenirs", compat::LAUNCHER_5]), || {
            assert!(offers("souvenirs"));
            assert!(!offers("banners"));
        });
        // a server too old for souvenirs doesn't offer them
        with_test_state(with(&["souvenirs"]), || {
            assert!(!offers("souvenirs"));
            assert_eq!(outdated(), vec!["souvenirs"]);
        });
    }
}
