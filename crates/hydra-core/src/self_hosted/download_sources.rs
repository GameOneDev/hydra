//! Fork: download sources synced from the self-hosted server get official
//! Hydra's ids.
//!
//! The server keeps a user's sources under its own ids (UUIDs), and the
//! sync stores each one under that id (`sync_download_sources_from_api`,
//! upstream's code). Official Hydra knows sources by its own 8-character ids:
//! the "new download options" check skips any other id, the migration skips
//! the entry (it's remote), and Sync All and a game's `downloadSourceIds[]`
//! would send the UUID to official Hydra. So each such entry is registered
//! on official Hydra (`POST /download-sources {url}`, the public call
//! upstream's own add and migration make) and stored under the id it
//! answers. v4 imports and entries left after the server is removed are
//! repaired the same way, at startup.
//!
//! Only UUID-shaped ids qualify (what hydra-server hands out), so a user who
//! never had a server sends nothing new.

use std::time::Duration;

use hydra_db::{Db, keys};
use serde_json::{Map, Value, json};

use crate::api::{HydraApi, Options};

/// The same timeout as upstream's migration.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A hydra-server id: a UUID (`8-4-4-4-12` hex digits).
pub fn is_server_id(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Two source URLs are the same source (official Hydra may drop a trailing
/// slash or spaces).
fn same_url(a: &str, b: &str) -> bool {
    let normal = |url: &str| url.trim().trim_end_matches('/').to_string();
    normal(a) == normal(b)
}

/// What [`register_with`] did, for the log and the tests.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Stored again under official Hydra's id.
    pub rekeyed: usize,
    /// Dropped: the same source was already stored under another id.
    pub dropped: usize,
    /// Left as they were (official Hydra refused, or a dry run).
    pub kept: usize,
}

/// Registers every server-id entry with `post` (the URL in, official's
/// record out) and stores it under the id that comes back. A failure keeps
/// the entry: the next sync or start tries again.
pub fn register_with(
    db: &Db,
    dry_run: bool,
    mut post: impl FnMut(&str) -> Result<Value, String>,
) -> Outcome {
    let mut outcome = Outcome::default();
    let entries: Vec<(String, Map<String, Value>)> =
        db.entries(keys::DOWNLOAD_SOURCES).unwrap_or_default();
    for (key, source) in &entries {
        if source.get("isRemote").and_then(Value::as_bool) != Some(true) || !is_server_id(key) {
            continue;
        }
        let Some(url) = source
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.trim().is_empty())
        else {
            continue;
        };
        // the same source under another id (added on this device, or
        // re-keyed already): this copy only duplicates it
        // (of two server-id copies, the first by key stays and is registered)
        let duplicate = entries.iter().any(|(other, record)| {
            other != key
                && (!is_server_id(other) || other < key)
                && record
                    .get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|other_url| same_url(other_url, url))
        });
        if duplicate {
            if dry_run {
                log::info!("self-hosted: dry run, would drop the duplicate source {url}");
                outcome.kept += 1;
            } else if db.delete_in(keys::DOWNLOAD_SOURCES, key).is_ok() {
                outcome.dropped += 1;
            }
            continue;
        }
        if dry_run {
            log::info!("self-hosted: dry run, would register {url} on official Hydra");
            outcome.kept += 1;
            continue;
        }
        let official = match post(url) {
            Ok(Value::Object(record)) => record,
            Ok(_) => {
                outcome.kept += 1;
                continue;
            }
            Err(error) => {
                log::error!("self-hosted: couldn't register download source {url}: {error}");
                outcome.kept += 1;
                continue;
            }
        };
        let id = match official.get("id") {
            Some(Value::String(id)) if !id.is_empty() => id.clone(),
            Some(Value::Number(id)) => id.to_string(),
            _ => {
                outcome.kept += 1;
                continue;
            }
        };
        // removed by the user meanwhile: don't bring it back
        if db.get_in::<Value>(keys::DOWNLOAD_SOURCES, key).is_none() {
            continue;
        }
        let existing = db.get_in::<Map<String, Value>>(keys::DOWNLOAD_SOURCES, &id);
        if let Some(mut existing) = existing {
            // official already has it, stored here under its own spelling of
            // the URL: that entry takes the server's, or the next server sync
            // would add (and register) this copy again
            let stored_url = existing.get("url").and_then(Value::as_str);
            if !stored_url.is_some_and(|stored| same_url(stored, url)) {
                existing.insert("url".into(), json!(url));
                if let Err(error) = db.put_in(keys::DOWNLOAD_SOURCES, &id, &Value::Object(existing))
                {
                    log::error!("self-hosted: couldn't store download source {url}: {error}");
                    outcome.kept += 1;
                    continue;
                }
            }
        } else {
            let mut stored = official;
            // the server's URL stays, so the next server sync and the
            // delete by URL keep matching it
            stored.insert("url".into(), json!(url));
            stored.insert("isRemote".into(), json!(true));
            let created = source
                .get("createdAt")
                .cloned()
                .unwrap_or_else(|| json!(crate::library_actions::now_iso()));
            stored.insert("createdAt".into(), created);
            if let Err(error) = db.put_in(keys::DOWNLOAD_SOURCES, &id, &Value::Object(stored)) {
                log::error!("self-hosted: couldn't store download source {url}: {error}");
                outcome.kept += 1;
                continue;
            }
        }
        if db.delete_in(keys::DOWNLOAD_SOURCES, key).is_ok() {
            outcome.rekeyed += 1;
        }
    }
    if outcome != Outcome::default() {
        log::info!(
            "self-hosted: download sources given official ids: {} re-keyed, {} duplicates dropped, {} kept",
            outcome.rekeyed,
            outcome.dropped,
            outcome.kept
        );
    }
    outcome
}

/// [`register_with`] against official Hydra (blocking: worker threads).
pub fn register_on_official(db: &Db, api: &HydraApi, dry_run: bool) -> Outcome {
    register_with(db, dry_run, |url| {
        let options = Options {
            needs_auth: false,
            timeout: Some(TIMEOUT),
        };
        api.post("/download-sources", &json!({ "url": url }), options)
            .map_err(|error| error.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::test_server;

    const UUID: &str = "3f2b9c1e-8a4d-4e6f-9b0a-1c2d3e4f5a6b";

    fn put(db: &Db, key: &str, record: Value) {
        db.put_in(keys::DOWNLOAD_SOURCES, key, &record).unwrap();
    }

    fn get(db: &Db, key: &str) -> Option<Value> {
        db.get_in(keys::DOWNLOAD_SOURCES, key)
    }

    #[test]
    fn only_uuids_are_server_ids() {
        assert!(is_server_id(UUID));
        assert!(!is_server_id("AbCd1234"));
        assert!(!is_server_id("3f2b9c1e-8a4d-4e6f-9b0a-1c2d3e4f5a6"));
        assert!(!is_server_id("3f2b9c1e_8a4d-4e6f-9b0a-1c2d3e4f5a6b"));
        assert!(!is_server_id("zz2b9c1e-8a4d-4e6f-9b0a-1c2d3e4f5a6b"));
    }

    #[test]
    fn a_server_entry_is_stored_under_officials_id() {
        let db = test_server::temp_db();
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x.example/a.json", "isRemote": true, "createdAt": "2025-01-01T00:00:00.000Z" }),
        );
        let mut posted = Vec::new();
        let outcome = register_with(&db, false, |url| {
            posted.push(url.to_string());
            // official answers with its own record, and its own URL form
            Ok(
                json!({ "id": "AbCd1234", "url": "https://x.example/a.json/", "fingerprint": "f", "name": "A" }),
            )
        });
        assert_eq!(posted, ["https://x.example/a.json"]);
        assert_eq!(outcome.rekeyed, 1);
        assert_eq!(get(&db, UUID), None);
        let stored = get(&db, "AbCd1234").expect("re-keyed");
        assert_eq!(stored["url"], "https://x.example/a.json");
        assert_eq!(stored["isRemote"], true);
        assert_eq!(stored["fingerprint"], "f");
        assert_eq!(stored["createdAt"], "2025-01-01T00:00:00.000Z");
        // the "new download options" check now counts it
        let values: Vec<Value> = db.values(keys::DOWNLOAD_SOURCES).unwrap();
        assert_eq!(
            crate::download_sources_changes::api_source_ids(&values),
            ["AbCd1234"]
        );
    }

    #[test]
    fn other_entries_are_left_alone() {
        let db = test_server::temp_db();
        // official ids, and entries upstream's migration handles
        put(
            &db,
            "AbCd1234",
            json!({ "id": "AbCd1234", "url": "https://a", "isRemote": true }),
        );
        put(
            &db,
            "local-1",
            json!({ "id": "local-1", "url": "https://b", "isRemote": false }),
        );
        put(&db, UUID, json!({ "id": UUID, "url": "https://c" }));
        // a non-UUID remote id official may hand out: never touched
        put(
            &db,
            "12345",
            json!({ "id": 12345, "url": "https://d", "isRemote": true }),
        );
        let outcome = register_with(&db, false, |_| panic!("nothing to post"));
        assert_eq!(outcome, Outcome::default());
        assert_eq!(
            db.entries::<Value>(keys::DOWNLOAD_SOURCES).unwrap().len(),
            4
        );
    }

    #[test]
    fn a_failure_keeps_the_entry() {
        let db = test_server::temp_db();
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x", "isRemote": true }),
        );
        let outcome = register_with(&db, false, |_| Err("offline".into()));
        assert_eq!(outcome.kept, 1);
        assert!(get(&db, UUID).is_some());
        // an answer without an id too
        let outcome = register_with(&db, false, |_| Ok(json!({ "message": "?" })));
        assert_eq!(outcome.kept, 1);
        assert!(get(&db, UUID).is_some());
    }

    #[test]
    fn a_source_already_stored_is_not_posted_again() {
        let db = test_server::temp_db();
        put(
            &db,
            "AbCd1234",
            json!({ "id": "AbCd1234", "url": "https://x.example/a.json", "isRemote": true }),
        );
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x.example/a.json/ ", "isRemote": true }),
        );
        let outcome = register_with(&db, false, |_| panic!("already stored"));
        assert_eq!(outcome.dropped, 1);
        assert_eq!(get(&db, UUID), None);
        assert!(get(&db, "AbCd1234").is_some());
    }

    #[test]
    fn two_server_copies_of_one_source_leave_one() {
        let db = test_server::temp_db();
        let later = "ff2b9c1e-8a4d-4e6f-9b0a-1c2d3e4f5a6b";
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x", "isRemote": true }),
        );
        put(
            &db,
            later,
            json!({ "id": later, "url": "https://x", "isRemote": true }),
        );
        let outcome = register_with(&db, false, |_| Ok(json!({ "id": "AbCd1234" })));
        assert_eq!((outcome.rekeyed, outcome.dropped), (1, 1));
        let left: Vec<(String, Value)> = db.entries(keys::DOWNLOAD_SOURCES).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].0, "AbCd1234");
    }

    #[test]
    fn an_official_id_already_stored_keeps_one_entry() {
        let db = test_server::temp_db();
        put(
            &db,
            "AbCd1234",
            json!({ "id": "AbCd1234", "url": "https://other", "isRemote": true, "mine": 1 }),
        );
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x", "isRemote": true }),
        );
        let outcome = register_with(&db, false, |_| Ok(json!({ "id": "AbCd1234" })));
        assert_eq!(outcome.rekeyed, 1);
        assert_eq!(get(&db, UUID), None);
        let kept = get(&db, "AbCd1234").unwrap();
        assert_eq!(kept["mine"], 1);
        // it takes the server's URL, so the next server sync matches it
        // instead of adding (and registering) the copy again
        assert_eq!(kept["url"], "https://x");
    }

    #[test]
    fn a_dry_run_neither_posts_nor_writes() {
        let db = test_server::temp_db();
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x", "isRemote": true }),
        );
        let outcome = register_with(&db, true, |_| panic!("dry run"));
        assert_eq!(outcome.kept, 1);
        assert!(get(&db, UUID).is_some());
    }

    #[test]
    fn registers_through_official_hydra() {
        let (official, log) = test_server::serve_requests(|request| match request.path.as_str() {
            "/download-sources" => (200, r#"{"id":"AbCd1234","url":"https://x"}"#.into()),
            _ => (404, "{}".into()),
        });
        let api = HydraApi::for_tests(&official, "u1");
        let db = test_server::temp_db();
        put(
            &db,
            UUID,
            json!({ "id": UUID, "url": "https://x", "isRemote": true }),
        );
        // whatever the server state: official Hydra's public call
        let outcome = crate::self_hosted::with_test_state(
            test_server::server_state(
                "http://127.0.0.1:9",
                &["download-sources", "download-sources-deletes"],
            ),
            || register_on_official(&db, &api, false),
        );
        assert_eq!(outcome.rekeyed, 1);
        let requests = test_server::requests(&log);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].body, json!({ "url": "https://x" }));
        assert!(get(&db, "AbCd1234").is_some());
    }
}
