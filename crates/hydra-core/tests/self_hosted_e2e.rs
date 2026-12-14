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

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn custom_artwork_comes_back_for_the_library_and_for_other_users() {
    use hydra_core::self_hosted::artwork;
    let Some(owner) = e2e::setup("artwork-owner") else {
        return;
    };
    let url = format!("https://cdn.example.com/{}-grid.png", owner.user_id);
    owner
        .api
        .put(
            "/profile/games/steam/620/artwork/grids",
            &json!({ "source": "steamgriddb", "url": url }),
            Options::default(),
        )
        .expect("save the artwork");
    let mut rows = vec![
        json!({ "shop": "steam", "objectId": "620", "customIconUrl": "https://official/icon.png" }),
    ];
    assert!(artwork::overlay_own_library(&owner.api, &mut rows));
    assert_eq!(rows[0]["customLibraryImageUrl"], url.as_str());
    // no real subscription: official's stale image is left out of the
    // merge (the local one stays)
    assert!(rows[0].get("customIconUrl").is_none(), "{rows:?}");
    assert_eq!(rows[0]["customLogoImageUrl"], Value::Null);

    // another user of the server sees it on the owner's profile
    let viewer = e2e::setup("artwork-viewer").expect("setup");
    let mut library = json!({ "library": [{ "shop": "steam", "objectId": "620" }] });
    assert!(artwork::overlay_library_response(
        &viewer.api,
        &owner.user_id,
        &mut library
    ));
    assert_eq!(library["library"][0]["customLibraryImageUrl"], url.as_str());
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_banner_without_a_real_subscription_lives_on_the_server() {
    use hydra_core::profile::{ImageChange, update_profile};
    use hydra_core::self_hosted::{banner, profile};
    let Some(env) = e2e::setup("banner") else {
        return;
    };
    assert!(
        banner::upload_to_server(&env.api),
        "the stored user has the synthetic subscription"
    );
    // a 1x1 PNG
    let png: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let file = env.dir.join("banner.png");
    std::fs::write(&file, png).unwrap();
    // the stub official API refuses PATCH /profile: none is sent
    let answer = update_profile(
        &env.api,
        &reqwest::blocking::Client::new(),
        serde_json::Map::new(),
        ImageChange::Keep,
        ImageChange::Upload(file),
    )
    .expect("upload to the server");
    let url = answer["backgroundImageUrl"]
        .as_str()
        .expect("the server's URL")
        .to_string();
    assert!(url.starts_with(&env.server), "{url}");
    assert_eq!(
        reqwest::blocking::get(&url)
            .expect("public")
            .bytes()
            .unwrap()
            .as_ref(),
        png
    );

    // the profile official returns without a banner gets the server's, and
    // the user is a member of the viewer's server (here: their own)
    let filled = profile::filled(
        &env.api,
        &env.user_id,
        json!({ "id": env.user_id, "backgroundImageUrl": null }),
    );
    assert_eq!(filled["backgroundImageUrl"], url.as_str());
    assert!(profile::is_marked_member(&filled));

    // the removal: deleted on the server, no official PATCH (the stub
    // refuses one)
    let answer = update_profile(
        &env.api,
        &reqwest::blocking::Client::new(),
        serde_json::Map::new(),
        ImageChange::Keep,
        ImageChange::Remove,
    )
    .expect("removed on the server");
    assert_eq!(answer["backgroundImageUrl"], Value::Null);
    assert_eq!(banner::fallback(&env.api, &env.user_id), None);
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn the_servers_copy_of_a_sync_is_read_back_and_reset() {
    use hydra_core::achievement_store::StoredUnlock;
    use hydra_core::self_hosted::{achievements, mirror};
    let Some(env) = e2e::setup("mirror") else {
        return;
    };
    let context = env.api.auth_context().expect("signed in");
    let game_key = hydra_db::keys::game("steam", "620");
    let sync = mirror::Job::Sync {
        context: context.clone(),
        game_key: game_key.clone(),
        remote_id: format!("remote-{}", env.user_id),
        shop: "steam".into(),
        object_id: "620".into(),
        unlocks: vec![StoredUnlock::new("ACH_ONE", 1_700_000_000_000)],
    };
    mirror::send(&env.api, &sync);
    // another device reads it back (official has nothing)
    let rows = achievements::with_server_rows_of(
        &env.api,
        &env.db,
        &env.user_id,
        "steam",
        "620",
        "en",
        vec![],
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["name"], "ACH_ONE");
    assert_eq!(rows[0]["unlockTime"].as_f64(), Some(1_700_000_000_000.0));

    mirror::reset(
        &env.api,
        &game_key,
        &format!("remote-{}", env.user_id),
        true,
    );
    assert!(mirror::reset_pending(env.api.db(), &env.user_id, &game_key));
    for job in mirror::saved_resets(&env.api) {
        mirror::send(&env.api, &job);
    }
    assert!(!mirror::reset_pending(
        env.api.db(),
        &env.user_id,
        &game_key
    ));
    let rows = achievements::with_server_rows_of(
        &env.api,
        &env.db,
        &env.user_id,
        "steam",
        "620",
        "en",
        vec![],
    );
    assert!(rows.is_empty(), "{rows:?}");
}
