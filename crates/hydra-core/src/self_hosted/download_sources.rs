//! Fork: the account's download sources on the self-hosted server, so the
//! user's other computers get them.
//!
//! Since 5.0.4 the sources live on this computer (`crate::download_sources`)
//! and official Hydra keeps none: upstream only copies the ones older
//! versions left on the account, once. A server is the user's own, so with
//! one set up the list there is still followed:
//!
//! - a source added or removed here is remembered ([`added`], [`removing`])
//!   and sent by the next [`sync`], so a change made while the server is
//!   down, or too old for download sources ([`super::compat`]), isn't lost;
//! - [`sync`] stores the server's sources that this computer lacks. One
//!   removed on another computer stays here, as it always has.
//!
//! The server deletes by its own id or by the exact URL, and may have the
//! URL in another spelling (earlier versions sent it as typed), so a delete
//! finds the server's copies by [`normalize_url`] and names both.
//!
//! The log never names a source's URL, as upstream's doesn't: logs can be
//! sent to support.

use hydra_db::{Batch, Db, keys};
use serde_json::{Value, json};

use super::compat;
use crate::api::{ApiError, HydraApi, Options};
use crate::download_sources::fetch::normalize_url;
use crate::download_sources::{id_of, import, lock_new_sources, stored};

const PATH: &str = "/profile/download-sources";

/// The changes the server hasn't got yet, by server, account and source URL:
/// `{url, userId, sourceUrl, op}`. The name is from when only deletes were
/// kept; a record without `op` is one of those.
const PENDING_SUBLEVEL: &str = "self-hosted-download-source-deletes";
const ADD: &str = "add";
const DELETE: &str = "delete";

fn text<'a>(record: &'a Value, key: &str) -> &'a str {
    record.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The form two spellings of one URL share.
fn normal(url: &str) -> String {
    normalize_url(url).unwrap_or_else(|| url.trim().to_string())
}

fn same_url(a: &str, b: &str) -> bool {
    normal(a) == normal(b)
}

fn is_delete(record: &Value) -> bool {
    text(record, "op") != ADD
}

/// The server and account a change is for; none without a server or a
/// session.
fn scope(api: &HydraApi) -> Option<(String, String)> {
    Some((super::url()?, api.auth_context()?.user_id))
}

fn prefix(server: &str, user_id: &str) -> String {
    format!("{server}|{user_id}|")
}

fn pending(db: &Db, server: &str, user_id: &str) -> Vec<(String, Value)> {
    db.entries_with_prefix(PENDING_SUBLEVEL, &prefix(server, user_id))
        .unwrap_or_default()
}

/// The last change to a URL replaces an earlier one, in any spelling.
fn remember(db: &Db, api: &HydraApi, op: &str, url: &str) {
    let Some((server, user_id)) = scope(api) else {
        return;
    };
    if url.trim().is_empty() {
        return;
    }
    let record = json!({ "url": server, "userId": user_id, "sourceUrl": url, "op": op });
    let mut batch = Batch::default();
    for (key, earlier) in pending(db, &server, &user_id) {
        if same_url(text(&earlier, "sourceUrl"), url) {
            batch.delete_in(PENDING_SUBLEVEL, &key);
        }
    }
    let key = format!("{}{}", prefix(&server, &user_id), normal(url));
    let kept = batch
        .put_in(PENDING_SUBLEVEL, &key, &record)
        .and_then(|()| db.write(batch));
    if let Err(error) = kept {
        log::error!("self-hosted: couldn't remember a download source {op}: {error}");
    }
}

/// Drops a change the server has, unless the user made another one to the
/// same source meanwhile.
fn forget(db: &Db, key: &str, sent: &Value) {
    if db.get_in::<Value>(PENDING_SUBLEVEL, key).as_ref() == Some(sent)
        && let Err(error) = db.delete_in(PENDING_SUBLEVEL, key)
    {
        log::error!("self-hosted: couldn't forget a sent download source change: {error}");
    }
}

/// The source at `url` was added here: the next [`sync`] adds it on the
/// server.
pub fn added(db: &Db, api: &HydraApi, url: &str) {
    remember(db, api, ADD, url);
}

/// The source `id`, or every source (`None`), is about to be removed here
/// (its record is still read): the next [`sync`] deletes it on the server.
/// "All" is each source this computer has, so one that another computer
/// added since stays.
pub fn removing(db: &Db, api: &HydraApi, id: Option<&str>) {
    for source in stored(db) {
        if id.is_none_or(|id| id_of(&source) == id) {
            remember(db, api, DELETE, text(&source, "url"));
        }
    }
}

/// Sends the remembered changes, then stores the server's sources that
/// aren't here; the next refresh downloads and matches them. Returns the ids
/// it stored. Nothing without a session, or with a server that doesn't offer
/// download sources (the changes wait for one that does). An error when the
/// server didn't answer. Blocking.
pub fn sync(db: &Db, api: &HydraApi) -> Result<Vec<String>, ApiError> {
    let generation = api.auth_generation();
    let Some((server, user_id)) = scope(api) else {
        return Ok(Vec::new());
    };
    if !super::offers_after_probe(compat::DOWNLOAD_SOURCES) {
        return if super::has_capabilities() {
            Ok(Vec::new())
        } else {
            Err(ApiError::Network(
                "the self-hosted server hasn't answered yet".into(),
            ))
        };
    }
    let Value::Array(mut remote) = api.get(PATH, &[], Options::default())? else {
        log::warn!("self-hosted: the server's download sources are not a list");
        return Ok(Vec::new());
    };
    // another account's or server's list must not be stored for this one
    let current = || api.is_generation_current(generation) && super::url() == Some(server.clone());
    if !current() {
        return Ok(Vec::new());
    }
    let failed = send_changes(db, api, &server, &user_id, &mut remote);
    if !current() {
        return Ok(Vec::new());
    }

    let _adding = lock_new_sources();
    // removed here while the list was read: not stored again
    for (_, change) in pending(db, &server, &user_id) {
        if is_delete(&change) {
            remote.retain(|copy| !same_url(text(copy, "url"), text(&change, "sourceUrl")));
        }
    }
    let sources = import::missing(&remote, &stored(db));
    let mut batch = Batch::default();
    let result = sources
        .iter()
        .try_for_each(|source| batch.put_in(keys::DOWNLOAD_SOURCES, text(source, "id"), source))
        .and_then(|()| db.write(batch));
    if let Err(error) = result {
        log::error!("self-hosted: couldn't store the server's download sources: {error}");
        return Ok(Vec::new());
    }
    if !sources.is_empty() {
        log::info!(
            "self-hosted: {} download sources from the server",
            sources.len()
        );
    }
    // the stored sources count even when a change didn't reach the server
    match failed {
        Some(error) if sources.is_empty() => Err(error),
        _ => Ok(sources.iter().map(id_of).collect()),
    }
}

/// Sends the remembered changes to the server whose list is `remote`, and
/// takes the deleted ones out of it. A change that fails stays remembered;
/// the first error is returned.
fn send_changes(
    db: &Db,
    api: &HydraApi,
    server: &str,
    user_id: &str,
    remote: &mut Vec<Value>,
) -> Option<ApiError> {
    let changes = pending(db, server, user_id);
    if changes.is_empty() {
        return None;
    }
    let local = stored(db);
    let mut failed = None;
    let mut fail = |what: &str, error: ApiError| {
        log::warn!("self-hosted: couldn't {what} a download source on the server: {error}");
        failed.get_or_insert(error);
    };
    let mut adds = Vec::new();
    for (key, change) in changes {
        let url = text(&change, "sourceUrl").to_string();
        if !is_delete(&change) {
            if remote.iter().any(|copy| same_url(text(copy, "url"), &url)) {
                forget(db, &key, &change);
            } else {
                adds.push((key, change, url));
            }
            continue;
        }
        // stored here again since (a delete an earlier version remembered)
        if local
            .iter()
            .any(|source| same_url(text(source, "url"), &url))
        {
            forget(db, &key, &change);
            continue;
        }
        let mut deleted = true;
        for copy in remote
            .iter()
            .filter(|copy| same_url(text(copy, "url"), &url))
        {
            if let Err(error) = api.delete(&delete_path(copy), Options::default()) {
                fail("delete", error);
                deleted = false;
            }
        }
        remote.retain(|copy| !same_url(text(copy, "url"), &url));
        if deleted {
            forget(db, &key, &change);
        }
    }
    if !adds.is_empty() {
        let urls: Vec<&str> = adds.iter().map(|(_, _, url)| url.as_str()).collect();
        match api.post(PATH, &json!({ "urls": urls }), Options::default()) {
            Ok(_) => {
                for (key, change, _) in &adds {
                    forget(db, key, change);
                }
            }
            Err(error) => fail("add", error),
        }
    }
    failed
}

/// The delete of one of the server's copies: by its id and its own spelling
/// of the URL.
fn delete_path(copy: &Value) -> String {
    let encode =
        |value: &str| ::url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
    let mut path = format!("{PATH}?all=false&url={}", encode(text(copy, "url")));
    let id = id_of(copy);
    if !id.is_empty() {
        path.push_str(&format!("&downloadSourceId={}", encode(&id)));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::test_server::{self, Recorded, requests, serve_requests};
    use crate::self_hosted::{State, with_test_state};

    const OFFERS: &[&str] = &[compat::DOWNLOAD_SOURCES, compat::LAUNCHER_5];
    const A: &str = "https://a.example/s.json";
    const B: &str = "https://b.example/s.json";

    fn put(db: &Db, id: &str, url: &str) {
        db.put_in(
            keys::DOWNLOAD_SOURCES,
            id,
            &json!({ "id": id, "url": url, "name": id, "status": "MATCHED" }),
        )
        .unwrap();
    }

    fn urls(db: &Db) -> Vec<String> {
        let mut urls: Vec<String> = stored(db)
            .iter()
            .map(|source| text(source, "url").to_string())
            .collect();
        urls.sort();
        urls
    }

    fn waiting(db: &Db) -> usize {
        db.entries::<Value>(PENDING_SUBLEVEL)
            .unwrap_or_default()
            .len()
    }

    /// The server's `list`; everything else answers `{}`.
    fn server(list: Value) -> (String, test_server::Log) {
        serve_requests(move |request: &Recorded| {
            (
                200,
                if request.method == "GET" {
                    list.to_string()
                } else {
                    "{}".into()
                },
            )
        })
    }

    fn sent(log: &test_server::Log, method: &str) -> Vec<Recorded> {
        let mut sent = requests(log);
        sent.retain(|request| request.method == method);
        sent
    }

    #[test]
    fn the_servers_sources_are_stored_once() {
        let (base, log) = server(json!([
            { "id": "srv-a", "url": "https://a.example/s.json/", "name": "A" },
            { "id": "srv-b", "url": B, "name": null },
        ]));
        // only the server is asked: official Hydra is unreachable
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "local", A);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            // through upstream's import, which the launcher calls
            let ids = import::from_account(db, &api).unwrap();
            assert_eq!(ids.len(), 1);
            assert_eq!(urls(db), [A, B]);
            let added = stored(db)
                .into_iter()
                .find(|source| text(source, "url") == B)
                .unwrap();
            assert!(crate::download_sources::is_pending(&added));
            // every sync asks again (another computer may have added one)
            assert!(import::from_account(db, &api).unwrap().is_empty());
        });
        assert_eq!(sent(&log, "GET").len(), 2);
        assert_eq!(requests(&log).len(), 2);
    }

    #[test]
    fn an_added_source_goes_to_the_server() {
        let (base, log) = server(json!([]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            added(db, &api, A);
            assert!(sync(db, &api).unwrap().is_empty());
            assert!(sync(db, &api).unwrap().is_empty());
        });
        let posts = sent(&log, "POST");
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].path, PATH);
        assert_eq!(posts[0].body, json!({ "urls": [A] }));
        assert_eq!(waiting(db), 0);
        assert_eq!(urls(db), [A]);
    }

    #[test]
    fn a_removed_source_is_deleted_there_and_not_stored_again() {
        // the server has the URL as an earlier version sent it
        let (base, log) = server(json!([
            { "id": "srv a", "url": "https://a.example/s.json#top" },
            { "id": "srv-b", "url": B },
        ]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        put(db, "b", B);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            removing(db, &api, Some("a"));
            db.delete_in(keys::DOWNLOAD_SOURCES, "a").unwrap();
            assert!(sync(db, &api).unwrap().is_empty());
        });
        let deletes = sent(&log, "DELETE");
        assert_eq!(deletes.len(), 1);
        assert_eq!(
            deletes[0].path,
            "/profile/download-sources?all=false&url=https%3A%2F%2Fa.example%2Fs.json%23top&downloadSourceId=srv+a"
        );
        assert_eq!(urls(db), [B]);
        assert_eq!(waiting(db), 0);
    }

    #[test]
    fn removing_all_keeps_what_another_computer_added() {
        let (base, log) = server(json!([
            { "id": "srv-a", "url": A },
            { "id": "srv-b", "url": B },
        ]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            removing(db, &api, None);
            db.delete_in(keys::DOWNLOAD_SOURCES, "a").unwrap();
            assert_eq!(sync(db, &api).unwrap().len(), 1);
        });
        assert_eq!(sent(&log, "DELETE").len(), 1);
        assert_eq!(urls(db), [B]);
    }

    #[test]
    fn a_change_waits_for_a_server_that_takes_it() {
        let (base, log) = server(json!([{ "id": "srv-a", "url": A }]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        put(db, "b", B);
        // too old for download sources: nothing is sent, nothing is lost
        let old = test_server::server_state(&base, &[compat::DOWNLOAD_SOURCES]);
        with_test_state(old, || {
            removing(db, &api, Some("a"));
            db.delete_in(keys::DOWNLOAD_SOURCES, "a").unwrap();
            added(db, &api, B);
            assert!(sync(db, &api).unwrap().is_empty());
        });
        assert!(requests(&log).is_empty());
        assert_eq!(waiting(db), 2);
        // updated
        with_test_state(test_server::server_state(&base, OFFERS), || {
            assert!(sync(db, &api).unwrap().is_empty());
        });
        assert_eq!(sent(&log, "DELETE").len(), 1);
        assert_eq!(sent(&log, "POST")[0].body, json!({ "urls": [B] }));
        assert_eq!(urls(db), [B]);
        assert_eq!(waiting(db), 0);
    }

    #[test]
    fn a_failed_delete_is_tried_again_and_the_source_stays_gone() {
        let (base, _log) = serve_requests(|request| match request.method.as_str() {
            "GET" => (200, json!([{ "id": "srv-a", "url": A }]).to_string()),
            _ => (500, "{}".into()),
        });
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            removing(db, &api, Some("a"));
            db.delete_in(keys::DOWNLOAD_SOURCES, "a").unwrap();
            // an error, so the launcher tries again soon
            assert!(matches!(
                sync(db, &api),
                Err(ApiError::Status { status: 500, .. })
            ));
        });
        assert!(urls(db).is_empty());
        assert_eq!(waiting(db), 1);
    }

    #[test]
    fn the_last_change_to_a_source_wins() {
        let (base, log) = server(json!([{ "id": "srv-a", "url": A }]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            // removed and added again, in another spelling
            removing(db, &api, Some("a"));
            added(db, &api, "https://a.example/s.json/");
            assert_eq!(waiting(db), 1);
            assert!(sync(db, &api).unwrap().is_empty());
        });
        assert!(sent(&log, "DELETE").is_empty());
        assert!(sent(&log, "POST").is_empty());
        assert_eq!(waiting(db), 0);
    }

    #[test]
    fn a_delete_remembered_by_an_earlier_version_is_sent() {
        let (base, log) = server(json!([
            { "id": "srv-a", "url": A },
            { "id": "srv-b", "url": B },
        ]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        // 5.0.3's records have no `op`; b was added here again since
        for url in [A, B] {
            db.put_in(
                PENDING_SUBLEVEL,
                &format!("{base}|u1|{url}"),
                &json!({ "url": base, "userId": "u1", "sourceUrl": url }),
            )
            .unwrap();
        }
        put(db, "b", B);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            assert!(sync(db, &api).unwrap().is_empty());
        });
        let deletes = sent(&log, "DELETE");
        assert_eq!(deletes.len(), 1);
        assert!(deletes[0].path.contains("downloadSourceId=srv-a"));
        assert_eq!(urls(db), [B]);
        assert_eq!(waiting(db), 0);
    }

    #[test]
    fn nothing_is_remembered_without_a_server_or_for_another_account() {
        let (base, log) = server(json!([]));
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let db = api.db();
        put(db, "a", A);
        with_test_state(State::default(), || {
            added(db, &api, A);
            removing(db, &api, None);
        });
        assert_eq!(waiting(db), 0);
        with_test_state(test_server::server_state(&base, OFFERS), || {
            added(db, &api, A);
            let other = HydraApi::for_tests("http://127.0.0.1:9", "u2");
            assert!(sync(db, &other).unwrap().is_empty());
        });
        assert!(sent(&log, "POST").is_empty());
        assert_eq!(waiting(db), 1);
    }
}
