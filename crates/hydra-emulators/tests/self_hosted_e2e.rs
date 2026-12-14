//! Fork: cloud emulation saves against a running hydra-server (`#[ignore]`;
//! see hydra-core's `tests/support/self_hosted_e2e.rs` for how to run them).

#[path = "../../hydra-core/tests/support/self_hosted_e2e.rs"]
mod e2e;

use hydra_core::api::Options;
use hydra_emulators::emulation_saves::{self, UploadInput};

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn an_emulation_save_goes_up_comes_back_and_is_deleted() {
    let Some(env) = e2e::setup("emulation") else {
        return;
    };
    let http = emulation_saves::transfer_client();
    let bytes = b"memory card bytes".to_vec();
    let saved = emulation_saves::upload(
        &env.api,
        &env.db,
        &http,
        UploadInput {
            platform: "Sony Playstation 2".into(),
            emulator: "pcsx2".into(),
            object_id: Some("lb-123".into()),
            save_identity: "Mcd001.ps2".into(),
            file_name: "Mcd001.ps2".into(),
            label: "first".into(),
            local_last_modified_at: emulation_saves::iso(1_700_000_000_000.0),
            bytes: bytes.clone(),
            metadata: None,
        },
    )
    .expect("upload");
    assert!(!saved.id.is_empty());
    assert_eq!(saved.file_name, "Mcd001.ps2");
    // listed, with the launcher's own query
    let listed = env
        .api
        .get(
            "/profile/emulation-saves",
            &[
                ("platform", "Sony Playstation 2".into()),
                ("emulator", "pcsx2".into()),
                ("saveKind", "game_save".into()),
            ],
            Options::default(),
        )
        .expect("list");
    let ids: Vec<&str> = listed
        .as_array()
        .expect("an array")
        .iter()
        .filter_map(|save| save["id"].as_str())
        .collect();
    assert!(ids.contains(&saved.id.as_str()), "{listed}");
    // the same bytes come back
    let downloaded =
        emulation_saves::download_bytes(&env.api, &env.db, &http, &saved.id).expect("download");
    assert_eq!(downloaded, bytes);
    let renamed =
        emulation_saves::update_label(&env.api, &env.db, &saved.id, "renamed").expect("rename");
    assert_eq!(renamed.label.as_deref(), Some("renamed"));
    emulation_saves::delete(&env.api, &env.db, &saved.id).expect("delete");
    let listed = env
        .api
        .get(
            "/profile/emulation-saves",
            &[("platform", "Sony Playstation 2".into())],
            Options::default(),
        )
        .expect("list again");
    assert!(
        !listed
            .as_array()
            .is_some_and(|saves| saves.iter().any(|s| s["id"] == saved.id.as_str())),
        "{listed}"
    );
}
