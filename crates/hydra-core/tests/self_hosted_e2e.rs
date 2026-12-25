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

/// 5.0.4 keeps the sources on the computer: the server is how the user's
/// other computers get them.
#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn two_computers_share_their_download_sources() {
    use hydra_core::download_sources::{import, stored};
    use hydra_core::self_hosted::download_sources as shared;

    let Some(env) = e2e::setup("shared-sources") else {
        return;
    };
    let url = format!("https://sources.example.com/{}.json", env.user_id);
    let source = json!({ "id": "one", "name": "One", "url": url, "status": "MATCHED" });
    env.db
        .put_in(hydra_db::keys::DOWNLOAD_SOURCES, "one", &source)
        .expect("store");
    shared::added(&env.db, &env.api, &url);
    assert!(
        import::from_account(&env.db, &env.api)
            .expect("send")
            .is_empty()
    );

    // the other computer: the same account, a database of its own
    let db = std::sync::Arc::new(hydra_db::Db::open(env.dir.join("second")).expect("db"));
    let api = hydra_core::api::HydraApi::new(db.clone(), reqwest::blocking::Client::new());
    api.sign_in(&e2e::token(&env.user_id), "refresh", 3600.0);
    assert_eq!(import::from_account(&db, &api).expect("receive").len(), 1);
    assert_eq!(stored(&db)[0]["url"], url.as_str());

    // removed there: gone from the server, and not stored there again
    shared::removing(&db, &api, None);
    hydra_core::download_sources::remove(&db, None).expect("remove");
    assert!(import::from_account(&db, &api).expect("delete").is_empty());
    assert!(stored(&db).is_empty());
    let listed = api
        .get("/profile/download-sources", &[], Options::default())
        .expect("list");
    assert_eq!(listed, json!([]));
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

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_souvenir_goes_to_the_server_and_is_listed_and_written_there() {
    use hydra_core::self_hosted::souvenirs;
    let Some(env) = e2e::setup("souvenirs") else {
        return;
    };
    // the synthetic subscription and a server offering souvenirs
    assert_eq!(
        souvenirs::upload_host(&env.db),
        souvenirs::UploadHost::Server
    );
    let png: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let remote_id = format!("remote-{}", env.user_id);
    let client_id = format!("client-{}", env.user_id);
    // as the worker asks: the server reserves the capture
    let presign = souvenirs::authorize(
        &env.api,
        &env.db,
        &json!({
            "imageExt": "png",
            "imageLength": png.len(),
            "clientId": client_id,
            "remoteGameId": remote_id,
        }),
    )
    .expect("presign");
    assert_eq!(presign["status"], "pending", "{presign}");
    let image_key = presign["imageKey"].as_str().expect("key").to_string();
    let upload = presign["presignedUrl"].as_str().expect("URL");
    assert!(upload.starts_with(&env.server), "{upload}");
    let status = reqwest::blocking::Client::new()
        .put(upload)
        .header("Content-Type", "image/png")
        .body(png.to_vec())
        .send()
        .expect("upload")
        .status();
    assert!(status.is_success(), "{status}");

    let game_key = hydra_db::keys::game("steam", "730");
    let answer = souvenirs::synchronize(
        &env.api,
        &env.db,
        &game_key,
        &json!({
            "id": remote_id,
            "achievements": [{ "name": "ACH_SOUVENIR", "unlockTime": 1_700_000_000_000_i64 }],
            "souvenirs": [{
                "clientId": client_id,
                "capturedAt": 1_700_000_000_000_i64,
                "achievementNames": ["ACH_SOUVENIR"],
                "imageKey": image_key,
            }],
        }),
        Options {
            needs_auth: true,
            ..Options::default()
        },
    )
    .expect("sync");
    let acks = answer["souvenirs"].as_array().expect("acknowledged");
    assert_eq!(acks.len(), 1, "{answer}");
    assert_eq!(acks[0]["clientId"], client_id.as_str());
    let id = acks[0]["id"].as_str().expect("id").to_string();

    // the profile's tab lists it from the server
    let page =
        hydra_core::profile::fetch_souvenirs(&env.api, &env.user_id, 20, 0, "recent", None, true)
            .expect("list");
    let items = page["items"].as_array().expect("a page");
    assert!(items.iter().any(|item| item["id"] == id.as_str()), "{page}");

    // the writes on it reach the server, which listed it (official's stub
    // knows no souvenirs)
    let liked = env
        .api
        .post(
            &format!("/users/{}/souvenirs/{id}/like", env.user_id),
            &json!({}),
            Options::default(),
        )
        .expect("like");
    assert_eq!(liked["likeCount"], 1, "{liked}");
    let hidden = env
        .api
        .patch(
            &format!("/profile/souvenirs/{id}/visibility"),
            &json!({ "visibility": "PRIVATE" }),
            Options::default(),
        )
        .expect("visibility");
    assert_eq!(hidden["visibility"], "PRIVATE", "{hidden}");

    // the account's setting is mirrored once per value
    let me = json!({ "id": env.user_id, "souvenirsVisibility": "PRIVATE" });
    assert!(souvenirs::mirror_now(&env.api, &me));
    assert!(!souvenirs::mirror_now(&env.api, &me), "sent once");

    env.api
        .delete(&format!("/profile/souvenirs/{id}"), Options::default())
        .expect("delete");
    let page =
        hydra_core::profile::fetch_souvenirs(&env.api, &env.user_id, 20, 0, "recent", None, true)
            .expect("list");
    let gone = page["items"]
        .as_array()
        .is_none_or(|items| items.iter().all(|item| item["id"] != id.as_str()));
    assert!(gone, "{page}");
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_played_slice_reaches_the_servers_heatmap() {
    use hydra_core::game_requests::AuthScope;
    use hydra_core::self_hosted::playtime;
    let Some(env) = e2e::setup("playtime") else {
        return;
    };
    let auth = AuthScope::capture(&env.api);
    assert!(playtime::send_now(
        &env.api, auth, "steam", "570", 125_400.0
    ));
    let days = env
        .api
        .get(playtime::PATH, &[("days", "7".into())], Options::default())
        .expect("heatmap");
    let today = playtime::local_day(chrono::Local::now());
    let day = days
        .as_array()
        .and_then(|days| days.iter().find(|day| day["day"] == today.as_str()))
        .unwrap_or_else(|| panic!("{days}"));
    assert_eq!(day["totalSeconds"], 125, "{day}");
    assert_eq!(day["games"][0]["objectId"], "570", "{day}");
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_720p_screenshot_gets_its_1080p_copy_on_the_server() {
    use hydra_core::screenshots::local::LocalScreenshot;
    use hydra_core::screenshots::store::LocalScreenshotStore;
    use hydra_core::self_hosted::hd_screenshots as hd;
    let Some(env) = e2e::setup("hdcopy") else {
        return;
    };
    let file = env.dir.join("shot.png");
    image::RgbImage::from_pixel(2560, 1440, image::Rgb([10, 120, 200]))
        .save(&file)
        .unwrap();
    // an official-shaped id (a UUID)
    let id = format!("{:08x}-0000-4000-8000-000000000001", std::process::id());
    let record: LocalScreenshot = serde_json::from_value(json!({
        "clientId": "c1", "ownerId": env.user_id, "shop": "steam", "gameTitle": "t",
        "path": file.to_string_lossy(), "capturedAt": 1, "width": 2560, "height": 1440,
        "state": "uploaded", "screenshotId": id, "uploadQuality": "STANDARD",
        "visibility": "PUBLIC",
    }))
    .unwrap();
    let store = LocalScreenshotStore::new(env.db.clone());
    store.put(record).unwrap();
    assert!(hd::mark_pending(&store, &env.db, "c1"));
    let now = 1_000;
    assert_eq!(
        hd::attempt(&store, &env.api, "c1", now),
        hd::Outcome::Uploaded
    );
    // official's 720p answer shows the server's copy
    let mut page = json!({ "items": [{
        "id": id, "imageUrl": "https://official.example/720.jpg", "width": 1280, "height": 720,
    }] });
    hd::prefer_copies(&env.api, "/profile/screenshots", &mut page);
    let item = &page["items"][0];
    assert_eq!(item["width"].as_f64(), Some(1920.0), "{page}");
    let url = item["imageUrl"].as_str().unwrap().to_string();
    assert!(url.starts_with(&env.server), "{url}");
    let bytes = reqwest::blocking::get(&url).unwrap().bytes().unwrap();
    assert!(bytes.starts_with(&[0xFF, 0xD8]), "a JPEG");

    assert_eq!(item["officialImageUrl"], "https://official.example/720.jpg");

    // official deleted it: the queued delete reaches the server
    assert!(hd::queue_deletes_of(
        &store,
        &env.db,
        std::slice::from_ref(&id)
    ));
    assert!(!hd::send_deletes(&env.api), "nothing left waiting");
    assert!(hd::queued_deletes(&env.api).is_empty());
    let mut page =
        json!({ "items": [{ "id": id, "imageUrl": "https://official.example/720.jpg" }] });
    // a fresh cooldown: an answer kept only because the lookup failed
    // wouldn't prove the copy is gone
    let cooldown = hd::Cooldown::new();
    hd::prefer_copies_with(&env.api, "/profile/screenshots", &mut page, &cooldown);
    assert_eq!(
        page["items"][0]["imageUrl"],
        "https://official.example/720.jpg"
    );
    let found = env
        .api
        .post(
            "/profile/hd-screenshots/lookup",
            &json!({ "screenshots": [{ "userId": env.user_id, "id": id }] }),
            hydra_core::api::Options::default(),
        )
        .expect("lookup");
    assert!(found["items"].get(&id).is_none(), "{found}");
    assert!(hd::delete(&env.api, &id), "a copy it doesn't have is fine");
}
