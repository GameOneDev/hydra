//! Fork: custom game artwork a self-hosted server keeps (capability
//! `custom-artwork`), as v4's self-hosted-artwork did. Official Hydra syncs
//! custom artwork only for subscribers; with a server the launcher uploads
//! it there (the router sends the artwork writes), and reads it back here:
//!
//! - the own library (`GET /profile/games/artwork`) in the library merge:
//!   the server's image wins; with neither the field is null (a removal on
//!   another device reaches this one). Official's image is the fallback for
//!   a real subscriber only, whose artwork deletes go to official too
//!   ([`delete_on_official`]); for anyone else official's stale image is
//!   left out of the merge (the local one stays), or a removal would come
//!   back from it, except where the server served the field last time
//!   (remembered per server and account): it was removed there, so it's
//!   cleared here too. Only then does the merge reconcile custom artwork with a
//!   server set (a failed read changes nothing).
//! - someone's library on their profile (`GET /profile/games/artwork/{id}`):
//!   a server image replaces official's, nothing else changes.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::api::{HydraApi, Options};
use crate::library_sync::MergeContext;

pub const FEATURE: &str = "custom-artwork";

/// Whether custom artwork changes sync anywhere: with a server set up, only
/// when it offers [`FEATURE`] (the router refuses the artwork calls
/// otherwise, a real subscription included); without one, only for a real
/// subscriber (official Hydra). Gates the uploads and the "won't sync"
/// notice of the artwork panel.
pub fn syncs(real_subscription: bool) -> bool {
    syncs_with(
        super::is_enabled(),
        super::offers(FEATURE),
        real_subscription,
    )
}

fn syncs_with(server: bool, offered: bool, real_subscription: bool) -> bool {
    if server { offered } else { real_subscription }
}

/// The server's artwork kinds and the profile rows' fields.
const FIELDS: [(&str, &str); 4] = [
    ("grids", "customLibraryImageUrl"),
    ("heroes", "customLibraryHeroImageUrl"),
    ("logos", "customLogoImageUrl"),
    ("icons", "customIconUrl"),
];

/// `shop:objectId` -> kind -> URL.
pub type ArtworkMap = HashMap<String, HashMap<String, String>>;

/// A row's `shop:objectId` (as the library merge keys it: a numeric
/// objectId counts).
fn key_of(row: &Value) -> Option<String> {
    let part = |key: &str| match row.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    Some(hydra_db::keys::game(&part("shop")?, &part("objectId")?))
}

/// `{artwork: [{shop, objectId, kind, url}]}`; `None` for anything else (a
/// 2xx that isn't the server's answer must not empty the artwork).
pub fn parse(body: &Value) -> Option<ArtworkMap> {
    let mut map = ArtworkMap::new();
    for entry in body.get("artwork")?.as_array()? {
        let text = |k: &str| {
            entry
                .get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        let (Some(key), Some(kind), Some(url)) = (key_of(entry), text("kind"), text("url")) else {
            continue;
        };
        if FIELDS.iter().any(|(k, _)| *k == kind) {
            map.entry(key)
                .or_default()
                .insert(kind.to_string(), url.to_string());
        }
    }
    Some(map)
}

/// Where the own library's server images are remembered, by server and
/// account: `["shop:objectId|field", ...]` the last merge took from it.
const SERVED_SUBLEVEL: &str = "self-hosted-artwork-served";

/// The own library: the server's image, else official's, else null.
/// Without a real subscription official's (stale) image is left out, so
/// the local one stays; but a field the server served last time (`served`)
/// is cleared: it was removed on the server. Returns the fields the server
/// serves now.
pub fn apply_own(
    rows: &mut [Value],
    map: &ArtworkMap,
    keep_official: bool,
    served: &HashSet<String>,
) -> HashSet<String> {
    let mut serving = HashSet::new();
    for row in rows {
        let key = key_of(row);
        let server = key.as_ref().and_then(|key| map.get(key));
        let Some(fields) = row.as_object_mut() else {
            continue;
        };
        for (kind, field) in FIELDS {
            let mark = key.as_ref().map(|key| format!("{key}|{field}"));
            if let Some(url) = server.and_then(|s| s.get(kind)) {
                fields.insert(field.to_string(), Value::String(url.clone()));
                serving.extend(mark);
                continue;
            }
            let official = matches!(fields.get(field), Some(Value::String(s)) if !s.is_empty());
            let removed = mark.is_some_and(|mark| served.contains(&mark));
            if !official || (!keep_official && removed) {
                fields.insert(field.to_string(), Value::Null);
            } else if !keep_official {
                fields.remove(field);
            }
        }
    }
    serving
}

fn served_key(api: &HydraApi) -> Option<String> {
    Some(format!("{}|{}", super::url()?, api.auth_context()?.user_id))
}

/// A real subscriber's artwork delete goes to official Hydra too (the
/// request v5 sends without a server) whenever a server is set up: the
/// router sent the first one to the server, or refused it when the server
/// doesn't offer custom artwork (or hasn't answered). Official's copy then
/// can't bring the image back.
pub fn delete_on_official(api: &HydraApi, shop: &str, object_id: &str, kind: &str) {
    if !super::is_enabled() || !crate::subscription::has_real_active_subscription(api.db()) {
        return;
    }
    let path = format!("/profile/games/{shop}/{object_id}/artwork/{kind}");
    let deleted = super::router::with_target(super::router::Target::Official, || {
        api.delete(&path, Options::default())
    });
    if let Err(error) = deleted {
        log::warn!("self-hosted: couldn't delete official's copy of the artwork: {error}");
    }
}

/// The mark of a row whose artwork came from the server (Big Picture shows
/// custom artwork for those even when the owner has no subscription).
pub const MARK: &str = "selfHostedArtwork";

/// Any of `rows` carries the server's artwork.
pub fn has_server_artwork(rows: &[Value]) -> bool {
    rows.iter()
        .any(|row| row.get(MARK).and_then(Value::as_bool) == Some(true))
}

/// Someone's library: a server image replaces official's (and marks the
/// row).
pub fn apply_other(rows: &mut [Value], map: &ArtworkMap) {
    for row in rows {
        let Some(server) = key_of(row).and_then(|key| map.get(&key)) else {
            continue;
        };
        let Some(fields) = row.as_object_mut() else {
            continue;
        };
        for (kind, field) in FIELDS {
            if let Some(url) = server.get(kind) {
                fields.insert(field.to_string(), Value::String(url.clone()));
                fields.insert(MARK.to_string(), Value::Bool(true));
            }
        }
    }
}

/// Overlays the server's artwork on the own library rows (the merge, a
/// worker thread: the router waits for the server's first answer and
/// refuses the read when the server lacks the feature). True when the
/// rows carry it.
pub fn overlay_own_library(api: &HydraApi, rows: &mut [Value]) -> bool {
    if !super::is_enabled() {
        return false;
    }
    let options = Options {
        needs_auth: true,
        timeout: Some(Duration::from_secs(10)),
    };
    match api.get("/profile/games/artwork", &[], options) {
        Ok(body) => match parse(&body) {
            Some(map) => {
                let real = crate::subscription::has_real_active_subscription(api.db());
                let key = served_key(api);
                let served: HashSet<String> = key
                    .as_ref()
                    .and_then(|key| api.db().get_in::<Vec<String>>(SERVED_SUBLEVEL, key))
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let serving = apply_own(rows, &map, real, &served);
                if let Some(key) = key
                    && serving != served
                {
                    let mut list: Vec<String> = serving.into_iter().collect();
                    list.sort();
                    if let Err(error) = api.db().put_in(SERVED_SUBLEVEL, &key, &list) {
                        log::warn!("self-hosted: couldn't keep the artwork's sources: {error}");
                    }
                }
                true
            }
            None => {
                log::warn!("self-hosted: unexpected artwork answer; the library keeps its own");
                false
            }
        },
        Err(error) => {
            log::warn!("self-hosted: couldn't read the library's artwork: {error}");
            false
        }
    }
}

/// The merge's context, reconciling custom artwork when the server's
/// artwork is on the rows (only official's rows when it isn't).
pub fn reconciling<'a>(ctx: &MergeContext<'a>, overlaid: bool) -> MergeContext<'a> {
    MergeContext {
        can_reconcile_custom_artwork: ctx.can_reconcile_custom_artwork || overlaid,
        auth: ctx.auth.clone(),
        current: ctx.current,
        progress: ctx.progress,
        epic_connection_id: ctx.epic_connection_id,
    }
}

const CACHE_TTL: Duration = Duration::from_secs(30);
/// A failed read is kept only this long (so a dead server doesn't hold
/// every page of a profile, and a live one is asked again soon).
const FAILED_TTL: Duration = Duration::from_secs(5);

/// The last user's artwork (v4 kept it 30 s), shared by a profile's pages.
struct Cached {
    server: String,
    user_id: String,
    at: Instant,
    map: Option<ArtworkMap>,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// `user_id`'s artwork on the server (`None`: no server offering it,
/// signed out, or the read failed). Cached 30 s (a failure 5 s); skipped
/// while the server's last probe failed. Worker threads.
pub fn for_user(api: &HydraApi, user_id: &str) -> Option<ArtworkMap> {
    let server = super::url()?;
    if !api.is_logged_in() || user_id.is_empty() || !super::offers_answering(FEATURE) {
        return None;
    }
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = cache.as_ref()
            && c.server == server
            && c.user_id == user_id
            && c.at.elapsed()
                < if c.map.is_some() {
                    CACHE_TTL
                } else {
                    FAILED_TTL
                }
        {
            return c.map.clone();
        }
    }
    let options = Options {
        needs_auth: true,
        timeout: Some(Duration::from_secs(5)),
    };
    let path = format!(
        "/profile/games/artwork/{}",
        crate::library_sync::encode_component(user_id)
    );
    let map = match api.get(&path, &[], options) {
        Ok(body) => parse(&body),
        Err(error) => {
            log::warn!("self-hosted: couldn't read a profile's artwork: {error}");
            None
        }
    };
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Cached {
        server,
        user_id: user_id.to_string(),
        at: Instant::now(),
        map: map.clone(),
    });
    map
}

/// Overlays `user_id`'s server artwork on a `/users/{id}/library` answer
/// (its `library` and `pinnedGames`). True when the server has artwork for
/// any of the user's games.
pub fn overlay_library_response(api: &HydraApi, user_id: &str, response: &mut Value) -> bool {
    let Some(map) = for_user(api, user_id) else {
        return false;
    };
    for list in ["library", "pinnedGames"] {
        if let Some(rows) = response.get_mut(list).and_then(Value::as_array_mut) {
            apply_other(rows, &map);
        }
    }
    !map.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_syncs_where_the_router_sends_it() {
        // a server set up decides, whatever the subscription
        assert!(super::syncs_with(true, true, false));
        assert!(!super::syncs_with(true, false, true));
        // no server: official Hydra, for a real subscriber only
        assert!(super::syncs_with(false, false, true));
        assert!(!super::syncs_with(false, false, false));
    }
    use crate::self_hosted::{State, test_server, with_test_state};
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_real_subscribers_delete_reaches_official_whenever_a_server_is_set() {
        let (official, log) = test_server::serve_requests(|_| (200, "{}".into()));
        let api = HydraApi::for_tests(&official, "art-del");
        let subscriber =
            json!({ "subscription": { "id": "plan", "expiresAt": "2999-01-01T00:00:00.000Z" } });
        api.db()
            .put(hydra_db::keys::USER, &subscriber)
            .expect("user");
        let unknown = State {
            url: Some("http://127.0.0.1:1".into()),
            capabilities: None,
        };
        with_test_state(State::default(), || {
            delete_on_official(&api, "steam", "1", "icon")
        });
        with_test_state(unknown, || delete_on_official(&api, "steam", "1", "icon"));
        with_test_state(
            test_server::server_state("http://127.0.0.1:1", &["cloud-saves"]),
            || delete_on_official(&api, "steam", "1", "hero"),
        );
        let sent: Vec<String> = test_server::requests(&log)
            .into_iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect();
        assert_eq!(
            sent,
            [
                "DELETE /profile/games/steam/1/artwork/icon",
                "DELETE /profile/games/steam/1/artwork/hero"
            ]
        );
    }

    fn artwork() -> Value {
        json!({"artwork": [
            {"shop": "steam", "objectId": "620", "kind": "grids", "url": "https://s/620-grid.png"},
            {"shop": "steam", "objectId": 440, "kind": "heroes", "url": "https://s/440-hero.png"},
            {"shop": "steam", "objectId": "620", "kind": "unknown", "url": "https://s/x.png"},
        ]})
    }

    #[test]
    fn only_the_servers_answer_counts() {
        assert!(parse(&Value::Null).is_none());
        assert!(parse(&json!({"artwork": "no"})).is_none());
        assert_eq!(parse(&json!({"artwork": []})), Some(ArtworkMap::new()));
        let map = parse(&artwork()).unwrap();
        assert_eq!(map["steam:620"].len(), 1);
        // a numeric objectId keys as the merge does
        assert_eq!(map["steam:440"]["heroes"], "https://s/440-hero.png");
    }

    #[test]
    fn the_own_library_takes_the_server_then_official_then_nothing() {
        let mut rows = vec![
            json!({"shop": "steam", "objectId": "620",
                   "customLibraryImageUrl": "https://official/grid.png",
                   "customIconUrl": "https://official/icon.png"}),
            json!({"shop": "steam", "objectId": 440, "customLogoImageUrl": null}),
        ];
        let both = rows.clone();
        let none = HashSet::new();
        let serving = apply_own(&mut rows, &parse(&artwork()).unwrap(), true, &none);
        assert!(serving.contains("steam:620|customLibraryImageUrl"));
        assert!(!serving.contains("steam:620|customIconUrl"));
        assert_eq!(rows[0]["customLibraryImageUrl"], "https://s/620-grid.png");
        assert_eq!(rows[0]["customIconUrl"], "https://official/icon.png");
        // without a real subscription official's image is left out (the
        // local one stays): a removal made on the server can't come back
        let mut other = both.clone();
        apply_own(&mut other, &parse(&artwork()).unwrap(), false, &none);
        assert!(other[0].get("customIconUrl").is_none());
        // unless the server served it last time: removed on another device
        let mut removed = both;
        let served: HashSet<String> = ["steam:620|customIconUrl".to_string()].into();
        apply_own(&mut removed, &parse(&artwork()).unwrap(), false, &served);
        assert_eq!(removed[0]["customIconUrl"], Value::Null);
        assert_eq!(other[0]["customLogoImageUrl"], Value::Null);
        assert_eq!(rows[0]["customLogoImageUrl"], Value::Null);
        assert_eq!(
            rows[1]["customLibraryHeroImageUrl"],
            "https://s/440-hero.png"
        );
        assert_eq!(rows[1]["customLibraryImageUrl"], Value::Null);
    }

    #[test]
    fn someone_elses_library_keeps_officials_values() {
        let mut rows = vec![json!({"shop": "steam", "objectId": "620",
            "customIconUrl": "https://official/icon.png"})];
        apply_other(&mut rows, &parse(&artwork()).unwrap());
        assert_eq!(rows[0]["customLibraryImageUrl"], "https://s/620-grid.png");
        assert_eq!(rows[0]["customIconUrl"], "https://official/icon.png");
        assert!(rows[0].get("customLogoImageUrl").is_none());
        assert!(has_server_artwork(&rows));
        assert!(!has_server_artwork(&[
            json!({"shop": "steam", "objectId": "1"})
        ]));
    }

    #[test]
    fn the_own_overlay_needs_the_servers_answer() {
        let (server, log) = test_server::serve_requests(|request| match request.path.as_str() {
            "/profile/games/artwork" => (200, artwork().to_string()),
            _ => (404, "{}".into()),
        });
        let api = HydraApi::for_tests(&server, "u1");
        let rows = || {
            vec![
                json!({"shop": "steam", "objectId": "620", "customLibraryImageUrl": "https://official/g.png"}),
            ]
        };

        // no server: nothing sent, nothing changed
        let mut plain = rows();
        assert!(!with_test_state(State::default(), || overlay_own_library(
            &api, &mut plain
        )));
        assert_eq!(plain, rows());
        assert!(log.lock().unwrap().is_empty());

        let mut overlaid = rows();
        assert!(with_test_state(
            test_server::server_state(&server, &[FEATURE]),
            || overlay_own_library(&api, &mut overlaid)
        ));
        assert_eq!(
            overlaid[0]["customLibraryImageUrl"],
            "https://s/620-grid.png"
        );

        // a 2xx that isn't the server's answer leaves the rows alone
        let (html, _) = test_server::serve_requests(|_| (200, "<html>portal</html>".into()));
        let api = HydraApi::for_tests(&html, "u1");
        let mut kept = rows();
        assert!(!with_test_state(
            test_server::server_state(&html, &[FEATURE]),
            || { overlay_own_library(&api, &mut kept) }
        ));
        assert_eq!(kept, rows());
    }

    #[test]
    fn a_profiles_artwork_is_read_once_and_only_from_a_server_offering_it() {
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let (server, _) = test_server::serve_requests(move |request| {
            if request.path == "/profile/games/artwork/friend%201" {
                counted.fetch_add(1, Ordering::SeqCst);
                (200, artwork().to_string())
            } else {
                (404, "{}".into())
            }
        });
        let api = HydraApi::for_tests(&server, "u1");
        let response = || json!({"library": [{"shop": "steam", "objectId": "620"}], "pinnedGames": [{"shop": "steam", "objectId": "620"}]});

        let mut lacking = response();
        assert!(!with_test_state(
            test_server::server_state(&server, &[]),
            || { overlay_library_response(&api, "friend 1", &mut lacking) }
        ));
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        with_test_state(test_server::server_state(&server, &[FEATURE]), || {
            let mut first = response();
            assert!(overlay_library_response(&api, "friend 1", &mut first));
            assert_eq!(
                first["library"][0]["customLibraryImageUrl"],
                "https://s/620-grid.png"
            );
            assert_eq!(
                first["pinnedGames"][0]["customLibraryImageUrl"],
                "https://s/620-grid.png"
            );
            let mut again = response();
            assert!(overlay_library_response(&api, "friend 1", &mut again));
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1, "cached");
    }
}
