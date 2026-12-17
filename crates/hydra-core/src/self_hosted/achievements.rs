//! Fork: the server's achievement data read back on a game's page.
//!
//! - [`with_server_rows`]: the user's own unlocks and souvenir images
//!   (`GET /users/{me}/games/achievements`, as v4 routed it). Images fill
//!   names official Hydra has none for (capability `souvenirs`). Unlocks are
//!   folded in for a user without a real subscription, whose unlocks only
//!   the server keeps across devices (capability `achievements`); never
//!   while a reset of the game hasn't reached the server. Never for Epic,
//!   whose unlocks official Hydra resolves itself (v4 forced it official).
//! - [`combined`]: the linked Steam/Epic view from the server when official
//!   Hydra has none (capability `achievements-combined`), for a game with a
//!   canonical id, with v4's per-game backoff.
//!
//! Official requests are unchanged and go first.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hydra_db::{Db, keys};
use serde_json::{Value, json};

use super::router::{Target, with_target};
use crate::achievement_store::StoredUnlock;
use crate::api::{ApiError, HydraApi, Options};

pub const UNLOCKS_FEATURE: &str = "achievements";
pub const IMAGES_FEATURE: &str = "souvenirs";
pub const COMBINED_FEATURE: &str = "achievements-combined";
const COMBINED_PATH: &str = "/profile/achievements/combined";
const TIMEOUT: Duration = Duration::from_secs(5);
/// v4's backoff after the server had nothing (or failed): 1, 5, 30 minutes.
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(30 * 60),
];

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn unlock_time(row: &Value) -> Option<f64> {
    if row.get("unlocked").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    row.get("unlockTime")
        .and_then(Value::as_f64)
        .filter(|t| *t != 0.0)
}

fn image(row: &Value) -> Option<&str> {
    row.get("imageUrl")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
}

/// What the server's rows may add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wants {
    pub images: bool,
    pub unlocks: bool,
}

/// Official's rows with the server's: images for names that have none,
/// unlocks (when `wants.unlocks`) for names official has no unlock time
/// for. Official's own values are never replaced.
pub fn merge_rows(official: Vec<Value>, server: &[Value], wants: Wants) -> Vec<Value> {
    let mut rows = official;
    let mut index: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (text(row, "name").to_uppercase(), i))
        .collect();
    for row in server {
        let name = text(row, "name");
        if name.is_empty() {
            continue;
        }
        let url = image(row).filter(|_| wants.images);
        let time = unlock_time(row).filter(|_| wants.unlocks);
        if url.is_none() && time.is_none() {
            continue;
        }
        let at = *index.entry(name.to_uppercase()).or_insert_with(|| {
            rows.push(json!({ "name": name }));
            rows.len() - 1
        });
        let target = &mut rows[at];
        if let Some(url) = url
            && image(target).is_none()
        {
            target["imageUrl"] = json!(url);
        }
        if let Some(time) = time
            && unlock_time(target).is_none()
        {
            target["unlockTime"] = json!(time);
            target["unlocked"] = json!(true);
        }
    }
    rows
}

/// Which of the server's data this game's page takes (none while the
/// server's last probe failed). Worker threads.
pub fn wants(db: &Db, user_id: &str, shop: &str, object_id: &str) -> Wants {
    if shop == "epic" || shop == "custom" || user_id.is_empty() {
        return Wants {
            images: false,
            unlocks: false,
        };
    }
    Wants {
        images: super::offers_answering(IMAGES_FEATURE),
        unlocks: super::offers_answering(UNLOCKS_FEATURE)
            && !crate::subscription::has_real_active_subscription(db)
            && !super::mirror::reset_pending(db, user_id, &keys::game(shop, object_id)),
    }
}

/// Official's `/users/{me}/games/achievements` rows with the server's
/// (see the module doc).
pub fn with_server_rows(
    api: &HydraApi,
    db: &Db,
    user_id: &str,
    query: &[(&str, String)],
    official: Vec<Value>,
) -> Vec<Value> {
    let value = |key: &str| {
        query
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or_default()
    };
    let wants = wants(db, user_id, value("shop"), value("objectId"));
    if !wants.images && !wants.unlocks {
        return official;
    }
    let options = Options {
        needs_auth: false,
        timeout: Some(TIMEOUT),
    };
    let path = format!("/users/{user_id}/games/achievements");
    match with_target(Target::SelfHosted, || api.get(&path, query, options)) {
        Ok(Value::Array(server)) => merge_rows(official, &server, wants),
        Ok(_) => official,
        Err(error) => {
            log::warn!(target: "achievements", "self-hosted: unlocks: {error}");
            official
        }
    }
}

/// [`with_server_rows`] for one game, in `language`.
pub fn with_server_rows_of(
    api: &HydraApi,
    db: &Db,
    user_id: &str,
    shop: &str,
    object_id: &str,
    language: &str,
    official: Vec<Value>,
) -> Vec<Value> {
    let query = [
        ("shop", shop.to_string()),
        ("objectId", object_id.to_string()),
        ("language", language.to_string()),
    ];
    with_server_rows(api, db, user_id, &query, official)
}

/// The rows of [`with_server_rows_of`] with the server's unlocks taken back
/// out: the game page shows them ([`with_unlocks_shown`]), but they never
/// reach the memory store, which the watcher uploads to official Hydra from.
pub fn with_server_rows_apart(
    api: &HydraApi,
    db: &Db,
    user_id: &str,
    shop: &str,
    object_id: &str,
    language: &str,
    official: Vec<Value>,
) -> (Vec<Value>, Vec<StoredUnlock>) {
    let official_unlocked: HashSet<String> = official
        .iter()
        .filter(|row| unlock_time(row).is_some())
        .map(|row| text(row, "name").to_uppercase())
        .collect();
    let rows = with_server_rows_of(api, db, user_id, shop, object_id, language, official);
    split_server_unlocks(rows, &official_unlocked)
}

/// Splits the unlocks of names official had none for out of `rows`; a row
/// added for its unlock alone goes with it.
pub fn split_server_unlocks(
    rows: Vec<Value>,
    official_unlocked: &HashSet<String>,
) -> (Vec<Value>, Vec<StoredUnlock>) {
    let mut unlocks = Vec::new();
    let mut kept = Vec::with_capacity(rows.len());
    for mut row in rows {
        let name = text(&row, "name");
        if let Some(time) = unlock_time(&row)
            && !official_unlocked.contains(&name.to_uppercase())
        {
            unlocks.push(StoredUnlock::new(name, time as i64));
            if let Some(map) = row.as_object_mut() {
                map.remove("unlockTime");
                map.remove("unlocked");
                if map.len() == 1 {
                    continue;
                }
            }
        }
        kept.push(row);
    }
    (kept, unlocks)
}

/// The page's unlocks with the server's added for names it lacks (display
/// only).
pub fn with_unlocks_shown(
    mut unlocked: Vec<StoredUnlock>,
    server: &[StoredUnlock],
) -> Vec<StoredUnlock> {
    let names: HashSet<String> = unlocked.iter().map(|u| u.name.to_uppercase()).collect();
    unlocked.extend(
        server
            .iter()
            .filter(|u| !names.contains(&u.name.to_uppercase()))
            .cloned(),
    );
    unlocked
}

static BACKOFFS: Mutex<Option<HashMap<String, (u32, Instant)>>> = Mutex::new(None);

fn backed_off(key: &str) -> bool {
    BACKOFFS
        .lock()
        .ok()
        .and_then(|b| {
            b.as_ref()?
                .get(key)
                .map(|(_, until)| Instant::now() < *until)
        })
        .unwrap_or(false)
}

fn note(key: &str, found: bool) {
    let Ok(mut backoffs) = BACKOFFS.lock() else {
        return;
    };
    let backoffs = backoffs.get_or_insert_with(HashMap::new);
    if found {
        backoffs.remove(key);
        return;
    }
    let failures = backoffs.get(key).map_or(0, |(n, _)| *n);
    let wait = BACKOFF[(failures as usize).min(BACKOFF.len() - 1)];
    backoffs.insert(key.to_string(), (failures + 1, Instant::now() + wait));
}

fn groups(value: &Value) -> Option<&Vec<Value>> {
    value
        .get("achievements")
        .and_then(Value::as_array)
        .filter(|g| !g.is_empty())
}

/// Fills the requested copy's empty variant images from `images` (upper
/// case name → URL).
pub fn fill_images(
    combined: &mut Value,
    shop: &str,
    object_id: &str,
    images: &HashMap<String, String>,
) {
    let Some(groups) = combined
        .get_mut("achievements")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for group in groups {
        let Some(variants) = group.get_mut("variants").and_then(Value::as_array_mut) else {
            continue;
        };
        for variant in variants {
            if text(variant, "shop") != shop
                || text(variant, "objectId") != object_id
                || image(variant).is_some()
            {
                continue;
            }
            if let Some(url) = images.get(&text(variant, "name").to_uppercase()) {
                variant["imageUrl"] = json!(url);
            }
        }
    }
}

/// `GET /profile/achievements/combined`: official's answer, or the
/// server's when official has none (see the module doc).
pub fn combined(
    api: &HydraApi,
    db: &Db,
    images: &HashMap<String, String>,
    path: &str,
    query: &[(&str, String)],
    options: Options,
) -> Result<Value, ApiError> {
    let official = api.get(path, query, options);
    if official.as_ref().is_ok_and(|v| groups(v).is_some())
        || !super::offers_answering(COMBINED_FEATURE)
    {
        return official;
    }
    let value = |key: &str| {
        query
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let (shop, object_id) = (value("shop"), value("objectId"));
    let key = keys::game(&shop, &object_id);
    let linked = db
        .get_in::<Value>(keys::GAMES, &key)
        .is_some_and(|game| !text(&game, "canonicalId").is_empty());
    if !linked || backed_off(&key) {
        return official;
    }
    let server = with_target(Target::SelfHosted, || {
        api.get(COMBINED_PATH, query, options)
    });
    match server {
        Ok(mut server) if groups(&server).is_some() => {
            note(&key, true);
            fill_images(&mut server, &shop, &object_id, images);
            Ok(server)
        }
        _ => {
            note(&key, false);
            official
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{State, test_server, with_test_state};

    fn names(rows: &[Value]) -> HashSet<String> {
        rows.iter()
            .map(|r| text(r, "name").to_uppercase())
            .collect()
    }

    const BOTH: Wants = Wants {
        images: true,
        unlocks: true,
    };

    #[test]
    fn server_rows_fill_only_what_official_lacks() {
        let official = vec![
            json!({"name": "A", "unlockTime": 10, "imageUrl": "https://official/a.jpg"}),
            json!({"name": "B", "unlockTime": 20}),
        ];
        let server = vec![
            json!({"name": "a", "unlocked": true, "unlockTime": 99, "imageUrl": "https://cloud/a.jpg"}),
            json!({"name": "B", "unlocked": true, "unlockTime": 98, "imageUrl": "https://cloud/b.jpg"}),
            json!({"name": "C", "unlocked": true, "unlockTime": 30, "imageUrl": null}),
            json!({"name": "D", "unlocked": false, "unlockTime": null, "imageUrl": "https://cloud/d.jpg"}),
        ];
        let rows = merge_rows(official.clone(), &server, BOTH);
        assert_eq!(rows[0], official[0]);
        assert_eq!(rows[1]["unlockTime"], 20);
        assert_eq!(rows[1]["imageUrl"], "https://cloud/b.jpg");
        assert_eq!(
            rows[2],
            json!({"name": "C", "unlockTime": 30.0, "unlocked": true})
        );
        assert_eq!(
            rows[3],
            json!({"name": "D", "imageUrl": "https://cloud/d.jpg"})
        );
        // images only: no unlock comes from the server
        let rows = merge_rows(
            official.clone(),
            &server,
            Wants {
                images: true,
                unlocks: false,
            },
        );
        assert_eq!(
            names(&rows),
            names(&[
                json!({"name":"A"}),
                json!({"name":"B"}),
                json!({"name":"D"})
            ])
        );
        assert!(rows.iter().all(|r| r["name"] != "C"));
    }

    #[test]
    fn the_servers_unlocks_are_shown_but_kept_apart() {
        let rows = vec![
            json!({ "name": "A", "unlockTime": 5, "unlocked": true }),
            json!({ "name": "B", "unlockTime": 7, "unlocked": true, "imageUrl": "b.png" }),
            json!({ "name": "C", "unlockTime": 9, "unlocked": true }),
            json!({ "name": "D", "imageUrl": "d.png" }),
        ];
        let official: HashSet<String> = ["A".to_string()].into();
        let (kept, unlocks) = split_server_unlocks(rows, &official);
        assert_eq!(
            kept,
            vec![
                json!({ "name": "A", "unlockTime": 5, "unlocked": true }),
                json!({ "name": "B", "imageUrl": "b.png" }),
                json!({ "name": "D", "imageUrl": "d.png" }),
            ]
        );
        assert_eq!(
            unlocks,
            vec![StoredUnlock::new("B", 7), StoredUnlock::new("C", 9)]
        );
        let shown = with_unlocks_shown(vec![StoredUnlock::new("b", 1)], &unlocks);
        assert_eq!(
            shown,
            vec![StoredUnlock::new("b", 1), StoredUnlock::new("C", 9)]
        );
    }

    #[test]
    fn the_server_is_asked_only_for_what_it_offers_and_never_for_epic() {
        let (base, log) = test_server::serve_requests(|_| {
            (
                200,
                r#"[{"name":"X","unlocked":true,"unlockTime":5}]"#.into(),
            )
        });
        let api = HydraApi::for_tests(&base, "u7");
        let db = api.db();
        let query = |shop: &str| {
            vec![
                ("shop", shop.to_string()),
                ("objectId", "10".to_string()),
                ("language", "en".to_string()),
            ]
        };
        with_test_state(State::default(), || {
            assert!(with_server_rows(&api, db, "u7", &query("steam"), vec![]).is_empty());
        });
        with_test_state(test_server::server_state(&base, &[UNLOCKS_FEATURE]), || {
            assert!(with_server_rows(&api, db, "u7", &query("epic"), vec![]).is_empty());
            let rows = with_server_rows(&api, db, "u7", &query("steam"), vec![]);
            assert_eq!(rows[0]["name"], "X");
            // a reset on its way to the server: its unlocks aren't read
            super::super::mirror::reset(&api, &keys::game("steam", "10"), "R", true);
            assert!(with_server_rows(&api, db, "u7", &query("steam"), vec![]).is_empty());
        });
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].path,
            "/users/u7/games/achievements?shop=steam&objectId=10&language=en"
        );
    }

    #[test]
    fn the_combined_view_comes_from_the_server_only_when_official_has_none() {
        let (official_base, _) = test_server::serve_requests(|request| {
            if request.path.contains("objectId=full") {
                (200, r#"{"achievements":[{"variants":[]}]}"#.into())
            } else {
                (200, r#"{"canonicalId":null,"achievements":[]}"#.into())
            }
        });
        let (server_base, log) = test_server::serve_requests(|_| {
            (
                200,
                r#"{"canonicalId":"c","achievements":[{"variants":[{"shop":"steam","objectId":"10","name":"a"}]}]}"#
                    .into(),
            )
        });
        let api = HydraApi::for_tests(&official_base, "u1");
        let db = test_server::temp_db();
        let _ = db.put_in(
            keys::GAMES,
            &keys::game("steam", "10"),
            &json!({"canonicalId": "c"}),
        );
        let images = HashMap::from([("A".to_string(), "https://cloud/a.jpg".to_string())]);
        let query = |id: &str| {
            vec![
                ("shop", "steam".to_string()),
                ("objectId", id.to_string()),
                ("language", "en".to_string()),
            ]
        };
        let options = Options::default();
        let state = test_server::server_state(&server_base, &[COMBINED_FEATURE]);
        with_test_state(state.clone(), || {
            // official has it
            combined(&api, &db, &images, COMBINED_PATH, &query("full"), options).unwrap();
            // no canonical id: not asked
            combined(&api, &db, &images, COMBINED_PATH, &query("20"), options).unwrap();
        });
        assert!(test_server::requests(&log).is_empty());
        with_test_state(test_server::server_state(&server_base, &[]), || {
            combined(&api, &db, &images, COMBINED_PATH, &query("10"), options).unwrap();
        });
        assert!(test_server::requests(&log).is_empty());
        with_test_state(state, || {
            let view = combined(&api, &db, &images, COMBINED_PATH, &query("10"), options).unwrap();
            assert_eq!(view["canonicalId"], "c");
            assert_eq!(
                view["achievements"][0]["variants"][0]["imageUrl"],
                "https://cloud/a.jpg"
            );
        });
        assert_eq!(test_server::requests(&log).len(), 1);
    }
}
