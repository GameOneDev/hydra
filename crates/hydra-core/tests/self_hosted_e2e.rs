//! Fork: hydra-core against a running hydra-server (`#[ignore]`; see
//! `support/self_hosted_e2e.rs` for how to run them).

#[path = "support/self_hosted_e2e.rs"]
mod e2e;

use hydra_core::api::{ApiError, Options};
use serde_json::{Value, json};

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_download_source_is_added_listed_and_deleted_on_the_server() {
    let Some(env) = e2e::setup("sources") else {
        return;
    };
    let url = format!("https://sources.example.com/{}.json", env.user_id);
    // as the v4 launcher (and the server's own portal) adds one
    env.api
        .post(
            "/profile/download-sources",
            &json!({ "urls": [url] }),
            Options::default(),
        )
        .expect("add");
    let listed = env
        .api
        .get(
            "/profile/download-sources",
            &[("take", "50".into()), ("skip", "0".into())],
            Options::default(),
        )
        .expect("list");
    let has = |listed: &Value| {
        listed
            .as_array()
            .is_some_and(|sources| sources.iter().any(|s| s["url"] == url.as_str()))
    };
    assert!(has(&listed), "{listed}");
    // v5 deletes by its local id; the server also takes the URL
    let encoded: String = url::form_urlencoded::byte_serialize(url.as_bytes()).collect();
    env.api
        .delete(
            &format!("/profile/download-sources?all=false&downloadSourceId=local-id&url={encoded}"),
            Options::default(),
        )
        .expect("delete");
    let listed = env
        .api
        .get(
            "/profile/download-sources",
            &[("take", "50".into()), ("skip", "0".into())],
            Options::default(),
        )
        .expect("list again");
    assert!(!has(&listed), "{listed}");
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn the_server_never_signs_the_user_out() {
    let Some(env) = e2e::setup("signout") else {
        return;
    };
    // the server refuses another token; official Hydra's session stays
    let db = std::sync::Arc::new(hydra_db::Db::open(env.dir.join("other-db")).expect("db"));
    let other = hydra_core::api::HydraApi::new(db, reqwest::blocking::Client::new());
    other.sign_in("bad", "refresh", 3600.0);
    let refused = other.get("/profile/emulation-saves", &[], Options::default());
    // it reached the server, which refused it
    assert!(
        matches!(refused, Err(ApiError::Status { status: 401, .. })),
        "{refused:?}"
    );
    assert!(other.is_logged_in());
}
