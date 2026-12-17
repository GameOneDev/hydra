//! Fork: the setup the self-hosted end-to-end tests share (included with
//! `#[path]` by the tests of hydra-core, hydra-cloud-save and
//! hydra-emulators).
//!
//! The tests are `#[ignore]`: they need a running hydra-server and the stub
//! of official Hydra its `tests/e2e` folder has. See that folder's README:
//!
//! ```text
//! node tests/e2e/stub-official-api.mjs            # official Hydra on :9911
//! HYDRA_SERVER_BIND=127.0.0.1:8799 HYDRA_SERVER_DATA_DIR=/tmp/hydra-e2e \
//!   HYDRA_OFFICIAL_API_URL=http://127.0.0.1:9911 \
//!   HYDRA_AUTO_DELETE_SAVES=false cargo run   # the server, keeping replaced saves
//! HYDRA_E2E_SERVER=http://127.0.0.1:8799 HYDRA_E2E_OFFICIAL=http://127.0.0.1:9911 \
//!   cargo test -p hydra-core -p hydra-cloud-save -p hydra-emulators \
//!   --test self_hosted_e2e -- --ignored --test-threads=1
//! ```
//!
//! Every test signs in as its own new user, so the server's data folder
//! needn't be empty.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use base64::Engine;
use hydra_core::api::HydraApi;
use hydra_core::self_hosted;
use hydra_db::Db;
use serde_json::json;

pub struct Env {
    pub db: Arc<Db>,
    pub api: Arc<HydraApi>,
    pub user_id: String,
    /// A scratch folder of the test's own.
    pub dir: PathBuf,
    pub server: String,
}

/// A user id no other run has used.
fn unique(test: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("e2e-{test}-{}-{nanos}", std::process::id())
}

/// A JWT-shaped token for `user_id` (the stub reads its `userId`).
pub fn token(user_id: &str) -> String {
    let encode = |json: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
    format!(
        "{}.{}.sig",
        encode(r#"{"alg":"none"}"#),
        encode(&json!({ "userId": user_id }).to_string())
    )
}

/// Signs a new user in against the stub and points the router at the
/// server, once it has answered its probe. `None` (the test then passes
/// without checking anything, and says so) when the two URLs aren't set.
pub fn setup(test: &str) -> Option<Env> {
    let (Ok(server), Ok(official)) = (
        std::env::var("HYDRA_E2E_SERVER"),
        std::env::var("HYDRA_E2E_OFFICIAL"),
    ) else {
        eprintln!("{test}: skipped, set HYDRA_E2E_SERVER and HYDRA_E2E_OFFICIAL");
        return None;
    };
    static OFFICIAL: Once = Once::new();
    OFFICIAL.call_once(|| {
        // SAFETY: set once, before any HydraApi reads it (an unsafe fn
        // only from edition 2024: hydra-cloud-save is 2021)
        #[allow(unused_unsafe)]
        unsafe {
            std::env::set_var("MAIN_VITE_API_URL", &official)
        };
    });
    let user_id = unique(test);
    let dir = std::env::temp_dir().join(&user_id);
    std::fs::create_dir_all(&dir).expect("scratch folder");
    let db = Arc::new(Db::open(dir.join("db")).expect("db"));
    self_hosted::probe::ensure_crypto_provider();
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .expect("client");
    let api = Arc::new(HydraApi::new(db.clone(), client));
    api.sign_in(&token(&user_id), "refresh", 3600.0);
    self_hosted::set_url(&db, Some(&server)).expect("server URL");
    self_hosted::init(&db);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !self_hosted::has_capabilities() {
        assert!(
            Instant::now() < deadline,
            "the server never answered its probe"
        );
        self_hosted::refresh_soon();
        std::thread::sleep(Duration::from_millis(200));
    }
    // the stored user, with the synthetic subscription a server brings
    let mut me = json!({ "id": user_id, "username": user_id, "subscription": null });
    self_hosted::subscription::inject(&mut me);
    db.put(hydra_db::keys::USER, &me).expect("user");
    Some(Env {
        db,
        api,
        user_id,
        dir,
        server,
    })
}
