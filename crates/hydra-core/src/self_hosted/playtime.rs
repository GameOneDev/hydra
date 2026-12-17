//! Fork: the playtime copy on the self-hosted server (capability
//! `playtime`), a port of v4's `reportPlaytimeToSelfHostedCloud` and its
//! untracked-session time (`recordUntrackedSessionTime`), which feed the
//! server's play heatmap.
//!
//! - Official Hydra gets exactly what v5 sends. The copy,
//!   `POST /profile/playtime {shop, objectId, deltaInSeconds, day}`, is sent
//!   only after official accepted the playtime PUT (v4 sent it before, so a
//!   PUT that failed and was resent later counted twice on the server).
//! - It runs on a thread of its own, so the watcher's bookkeeping after the
//!   PUT is never delayed by the server; quitting waits for it with the
//!   official uploads ([`wait_until`]).
//! - `day` is the player's local day when the copy is sent: a tick covers at
//!   most 3 minutes, but an emulator session (synced at its close) or a
//!   backlog sent on the next launch lands wholly on that day.
//! - Sessions that don't count Hydra playtime (Steam and Epic launches, whose
//!   time official gets from the store) send their time here only
//!   ([`record_untracked`]), as v4 did.
//! - A copy that fails is dropped (a retry could count twice). Custom games
//!   and slices under a second are never sent; a game official only knows
//!   from `POST /profile/games` (no remote id yet) has its first slice
//!   unsent, as in v4.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone};
use serde_json::{Value, json};

use crate::api::{HydraApi, Options};
use crate::game_requests::AuthScope;

pub const FEATURE: &str = "playtime";
pub const PATH: &str = "/profile/playtime";
const TIMEOUT: Duration = Duration::from_secs(5);

static API: OnceLock<Arc<HydraApi>> = OnceLock::new();
/// The copies being sent, so quitting can wait for them.
static IN_FLIGHT: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());
/// Untracked milliseconds by game key, carried until a whole second, with
/// the account they were played under (time from before an account change
/// is dropped, never sent for the next account).
static UNTRACKED: Mutex<Option<HashMap<String, Untracked>>> = Mutex::new(None);

/// An account's untracked milliseconds of one game.
type Untracked = (Option<AuthScope>, f64);

/// The app's API (at startup); without it no copy is sent.
pub fn install(api: Arc<HydraApi>) {
    let _ = API.set(api);
}

/// The player's local day of `now`, as v4's `localDay`.
pub fn local_day<Tz: TimeZone>(now: DateTime<Tz>) -> String {
    now.date_naive().format("%Y-%m-%d").to_string()
}

/// The copy's body; `None` for custom games and under a second.
pub fn body(shop: &str, object_id: &str, millis: f64, day: &str) -> Option<Value> {
    let seconds = (millis / 1000.0).trunc();
    if shop.is_empty()
        || shop == "custom"
        || object_id.is_empty()
        || seconds.is_nan()
        || seconds < 1.0
    {
        return None;
    }
    Some(json!({
        "shop": shop,
        "objectId": object_id,
        "deltaInSeconds": seconds as i64,
        "day": day,
    }))
}

/// Sends the copy on this thread, once the server is known to offer it.
/// True when the server took it.
pub fn send_now(api: &HydraApi, auth: AuthScope, shop: &str, object_id: &str, millis: f64) -> bool {
    let Some(body) = body(shop, object_id, millis, &local_day(chrono::Local::now())) else {
        return false;
    };
    // a copy that fails is dropped, so a server known to be down gets none
    // (and quitting doesn't wait for its timeout)
    if !super::offers_answering(FEATURE)
        || crate::test_mode::skip("self-hosted playtime (POST /profile/playtime)")
    {
        return false;
    }
    let options = Options {
        needs_auth: true,
        timeout: Some(TIMEOUT),
    };
    match auth.request(api, || api.post(PATH, &body, options)) {
        Ok(_) => true,
        Err(error) => {
            log::warn!(target: "hydra/self-hosted", "playtime {shop}:{object_id}: {error}");
            false
        }
    }
}

/// The copy of a slice official accepted (or of untracked time), sent on
/// its own thread. Nothing without a server.
pub fn mirror(auth: AuthScope, shop: &str, object_id: &str, millis: f64) {
    if !super::is_enabled() || body(shop, object_id, millis, "").is_none() {
        return;
    }
    let Some(api) = API.get().cloned() else {
        return;
    };
    let (shop, object_id) = (shop.to_string(), object_id.to_string());
    let spawned = std::thread::Builder::new()
        .name("self-hosted-playtime".into())
        .spawn(move || {
            crate::api_gate::with_priority(crate::api_gate::Priority::Background, || {
                send_now(&api, auth, &shop, &object_id, millis)
            });
        });
    match spawned {
        Ok(handle) => {
            let mut in_flight = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
            in_flight.retain(|h| !h.is_finished());
            in_flight.push(handle);
        }
        Err(error) => log::warn!(target: "hydra/self-hosted", "playtime: {error}"),
    }
}

/// Sends a session's untracked whole seconds (all of it when it `ended`).
pub fn flush_untracked(auth: Option<AuthScope>, key: &str, ended: bool) {
    let millis = take_untracked(auth, key, ended);
    if let (Some(auth), Some((shop, object_id))) = (auth, key.split_once(':')) {
        mirror(auth, shop, object_id, millis);
    }
}

/// How long quitting waits for the copies once official's uploads are done.
pub const QUIT_WAIT: Duration = Duration::from_secs(2);

/// Before quitting: waits for the copies being sent, until `deadline`.
pub fn wait_until(deadline: Instant) {
    let pending = std::mem::take(&mut *IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()));
    for handle in pending {
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Time a session played without counting Hydra playtime, under `auth`'s
/// account (only with a server set, and never for custom games).
pub fn record_untracked(auth: Option<AuthScope>, key: &str, millis: f64) {
    if !super::is_enabled() || key.starts_with("custom:") || millis.is_nan() || millis <= 0.0 {
        return;
    }
    let mut untracked = UNTRACKED.lock().unwrap_or_else(|e| e.into_inner());
    let entry = untracked
        .get_or_insert_with(HashMap::new)
        .entry(key.to_string())
        .or_insert((auth, 0.0));
    if entry.0 != auth {
        // another account now: the earlier account's time isn't this one's
        *entry = (auth, 0.0);
    }
    entry.1 += millis;
}

/// The whole seconds of `auth`'s untracked time to send now, in
/// milliseconds; the rest is carried, unless the session `ended`.
pub fn take_untracked(auth: Option<AuthScope>, key: &str, ended: bool) -> f64 {
    let mut untracked = UNTRACKED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = untracked.as_mut() else {
        return 0.0;
    };
    let Some(&(scope, total)) = map.get(key) else {
        return 0.0;
    };
    if scope != auth {
        map.remove(key);
        return 0.0;
    }
    let whole = (total / 1000.0).trunc() * 1000.0;
    if ended || total - whole <= 0.0 {
        map.remove(key);
    } else {
        map.insert(key.to_string(), (scope, total - whole));
    }
    whole
}

// ---- the profile's play heatmap ------------------------------------------

/// The heatmap's columns (v4's 13 weeks; v5's grid starts on Monday, so
/// at most 91 days).
pub const WEEKS: u32 = 13;
pub const HEATMAP_DAYS: u32 = WEEKS * 7;

/// The server's heatmap of `user_id` (the caller's own without the id:
/// another member's leaves out the games they hid).
pub fn heatmap_path(user_id: &str, is_me: bool) -> String {
    if is_me {
        PATH.to_string()
    } else {
        format!(
            "{PATH}/{}",
            crate::screenshots::feed::encode_component(user_id)
        )
    }
}

/// The server's `[{day, totalSeconds, games: [{shop, objectId, name,
/// seconds}]}]` as play days; a game without a name gets `title`'s (the
/// local library's), else is left out of the day's list.
pub fn normalize_heatmap(
    answer: &Value,
    title: impl Fn(&str, &str) -> Option<String>,
) -> Option<Vec<crate::leaderboards::PlayDay>> {
    let days = answer.as_array()?;
    Some(
        days.iter()
            .filter_map(|day| {
                let date = day.get("day")?.as_str()?;
                let valid =
                    date.len() == 10 && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok();
                let seconds = day.get("totalSeconds")?.as_f64()?;
                if !valid || seconds.is_nan() || seconds <= 0.0 {
                    return None;
                }
                let games = day
                    .get("games")
                    .and_then(Value::as_array)
                    .map(|games| {
                        games
                            .iter()
                            .filter_map(|game| {
                                let named = game
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|name| !name.is_empty())
                                    .map(str::to_string);
                                named.or_else(|| {
                                    title(
                                        game.get("shop")?.as_str()?,
                                        game.get("objectId")?.as_str()?,
                                    )
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(crate::leaderboards::PlayDay {
                    date: date.to_string(),
                    seconds,
                    games,
                })
            })
            .collect(),
    )
}

/// `now` as the UTC milliseconds of the same wall-clock time: the
/// leaderboards' heatmap keys its cells by the UTC date of its "now", and
/// the server's days are the player's local days.
pub fn local_now_ms<Tz: TimeZone>(now: DateTime<Tz>) -> i64 {
    now.naive_local().and_utc().timestamp_millis()
}

/// The heatmap of a profile (a worker thread): `None` without a server
/// offering it, one known to be down, or an answer that isn't a heatmap.
pub fn load_heatmap(
    api: &HydraApi,
    user_id: &str,
    is_me: bool,
    title: impl Fn(&str, &str) -> Option<String>,
) -> Option<Vec<crate::leaderboards::PlayDay>> {
    if !api.is_logged_in() || !super::offers_answering(FEATURE) {
        return None;
    }
    let answer = api
        .get(
            &heatmap_path(user_id, is_me),
            // a day more: the server counts days from its own (UTC) today,
            // which can be a day ahead of the player's
            &[("days", (HEATMAP_DAYS + 1).to_string())],
            Options {
                needs_auth: true,
                timeout: Some(Duration::from_secs(10)),
            },
        )
        .map_err(|e| log::warn!(target: "hydra/self-hosted", "play heatmap: {e}"))
        .ok()?;
    normalize_heatmap(&answer, title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::test_server::{self, requests, serve_requests};
    use crate::self_hosted::{State, with_test_state};
    use chrono::FixedOffset;

    #[test]
    fn the_day_is_the_players_local_day() {
        let offset = FixedOffset::west_opt(5 * 3600).unwrap();
        let late = offset.with_ymd_and_hms(2026, 3, 1, 23, 30, 0).unwrap();
        assert_eq!(late.naive_utc().date().to_string(), "2026-03-02");
        assert_eq!(local_day(late), "2026-03-01");
    }

    #[test]
    fn custom_games_and_slices_under_a_second_are_not_sent() {
        assert_eq!(body("custom", "x", 61_500.0, "d"), None);
        assert_eq!(body("steam", "620", 999.0, "d"), None);
        assert_eq!(body("steam", "", 61_500.0, "d"), None);
        assert_eq!(body("steam", "620", f64::NAN, "d"), None);
        assert_eq!(
            body("steam", "620", 61_500.0, "2026-03-01"),
            Some(json!({
                "shop": "steam",
                "objectId": "620",
                "deltaInSeconds": 61,
                "day": "2026-03-01",
            }))
        );
    }

    #[test]
    fn a_slice_reaches_the_server_that_offers_playtime() {
        let (server, log) = serve_requests(|_| (200, String::new()));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "player-1");
        let auth = AuthScope::capture(&api);
        let sent = with_test_state(test_server::server_state(&server, &[FEATURE]), || {
            send_now(&api, auth, "steam", "620", 61_500.0)
        });
        assert!(sent);
        let seen = requests(&log);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path, PATH);
        assert_eq!(seen[0].body["deltaInSeconds"], 61);
        assert_eq!(seen[0].body["objectId"], "620");
    }

    #[test]
    fn nothing_is_sent_without_the_capability_or_for_another_account() {
        let (server, log) = serve_requests(|_| (200, String::new()));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "player-2");
        let auth = AuthScope::capture(&api);
        with_test_state(test_server::server_state(&server, &[]), || {
            assert!(!send_now(&api, auth, "steam", "620", 61_500.0));
        });
        // no server: official has no such path
        with_test_state(State::default(), || {
            assert!(!send_now(&api, auth, "steam", "620", 61_500.0));
        });
        api.clear_session();
        with_test_state(test_server::server_state(&server, &[FEATURE]), || {
            assert!(!send_now(&api, auth, "steam", "620", 61_500.0));
        });
        assert!(requests(&log).is_empty());
    }

    #[test]
    fn the_servers_heatmap_becomes_play_days() {
        let answer = json!([
            { "day": "2026-03-01", "totalSeconds": 3600, "games": [
                { "shop": "steam", "objectId": "620", "name": "Portal 2", "seconds": 1800 },
                { "shop": "steam", "objectId": "570", "name": null, "seconds": 1200 },
                { "shop": "epic", "objectId": "x", "name": "", "seconds": 600 },
            ] },
            { "day": "2026-03-02", "totalSeconds": 0 },
            { "day": "garbage", "totalSeconds": 50 },
            { "totalSeconds": 50 },
        ]);
        let title =
            |shop: &str, id: &str| (shop == "steam" && id == "570").then(|| "Dota 2".into());
        let days = normalize_heatmap(&answer, title).expect("days");
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date, "2026-03-01");
        assert_eq!(days[0].seconds, 3600.0);
        assert_eq!(days[0].games, vec!["Portal 2", "Dota 2"]);
        assert_eq!(normalize_heatmap(&json!({ "items": [] }), title), None);
        assert_eq!(heatmap_path("me", true), "/profile/playtime");
        assert_eq!(heatmap_path("a b", false), "/profile/playtime/a%20b");
    }

    #[test]
    fn today_is_the_players_local_day_on_the_heatmap() {
        let offset = FixedOffset::east_opt(9 * 3600).unwrap();
        let now = offset.with_ymd_and_hms(2026, 3, 1, 1, 0, 0).unwrap();
        let days = vec![crate::leaderboards::PlayDay {
            date: "2026-03-01".into(),
            seconds: 60.0,
            games: vec![],
        }];
        let cells = crate::leaderboards::build_heatmap(&days, local_now_ms(now), WEEKS);
        let today = cells.iter().find(|cell| cell.is_today).expect("today");
        assert_eq!(crate::leaderboards::iso_day(today.date_ms), "2026-03-01");
        assert_eq!(today.seconds, 60.0);
        // in UTC it is still 28 February
        let utc = crate::leaderboards::build_heatmap(&days, now.timestamp_millis(), WEEKS);
        let today = utc.iter().find(|cell| cell.is_today).expect("today");
        assert_eq!(crate::leaderboards::iso_day(today.date_ms), "2026-02-28");
        assert_eq!(cells.len() as u32, HEATMAP_DAYS);
    }

    #[test]
    fn untracked_time_is_sent_in_whole_seconds() {
        let api = HydraApi::for_tests("http://127.0.0.1:9", "untracked-player");
        let auth = Some(AuthScope::capture(&api));
        let state = test_server::server_state("http://127.0.0.1:9", &[FEATURE]);
        with_test_state(state, || {
            let key = "steam:untracked-test";
            record_untracked(auth, key, 1500.0);
            record_untracked(auth, key, 700.0);
            assert_eq!(take_untracked(auth, key, false), 2000.0);
            record_untracked(auth, key, 900.0);
            // 200 carried + 900
            assert_eq!(take_untracked(auth, key, false), 1000.0);
            assert_eq!(take_untracked(auth, key, true), 0.0);
            assert_eq!(take_untracked(auth, key, false), 0.0);
            record_untracked(auth, "custom:x", 5000.0);
            assert_eq!(take_untracked(auth, "custom:x", true), 0.0);
        });
        // nothing is recorded without a server
        with_test_state(State::default(), || {
            record_untracked(auth, "steam:no-server", 5000.0);
            assert_eq!(take_untracked(auth, "steam:no-server", true), 0.0);
        });
    }

    #[test]
    fn untracked_time_stays_with_its_account() {
        let api = HydraApi::for_tests("http://127.0.0.1:9", "first-player");
        let first = Some(AuthScope::capture(&api));
        api.clear_session();
        let second = Some(AuthScope::capture(&api));
        assert_ne!(first, second);
        let state = test_server::server_state("http://127.0.0.1:9", &[FEATURE]);
        with_test_state(state, || {
            let key = "steam:untracked-accounts";
            record_untracked(first, key, 5000.0);
            // flushed for the next account: dropped, not sent as theirs
            assert_eq!(take_untracked(second, key, false), 0.0);
            assert_eq!(take_untracked(first, key, false), 0.0);
            record_untracked(first, key, 5000.0);
            record_untracked(second, key, 2000.0);
            assert_eq!(take_untracked(second, key, true), 2000.0);
        });
    }

    #[test]
    fn a_server_known_to_be_down_gets_no_copy() {
        let (server, log) = serve_requests(|_| (200, String::new()));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "player-down");
        let auth = AuthScope::capture(&api);
        let state = test_server::server_state(&server, &[FEATURE]);
        let sent = crate::self_hosted::with_test_status_error(|| {
            with_test_state(state, || send_now(&api, auth, "steam", "620", 61_500.0))
        });
        assert!(!sent);
        assert!(requests(&log).is_empty());
    }
}
