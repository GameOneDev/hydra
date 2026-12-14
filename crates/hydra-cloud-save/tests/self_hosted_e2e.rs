//! Fork: cloud saves v2 against a running hydra-server (`#[ignore]`; see
//! hydra-core's `tests/support/self_hosted_e2e.rs` for how to run them).

#[path = "../../hydra-core/tests/support/self_hosted_e2e.rs"]
mod e2e;

use hydra_cloud_save::context::PathContext;
use hydra_cloud_save::model::{GameId, SnapshotRef, SnapshotVariant};
use hydra_cloud_save::snapshot::{self, LocalBindings, LocalSnapshot, SourceFile};
use hydra_cloud_save::upload::{self, CreateOptions};
use hydra_cloud_save::{remote, Ctx};
use sha2::{Digest, Sha256};

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A one-file local snapshot of `content`, written under `dir`.
fn local(dir: &std::path::Path, game: &GameId, content: &[u8]) -> LocalSnapshot {
    let path = dir.join("save.dat");
    std::fs::write(&path, content).expect("save file");
    let variant_id = sha256(b"default");
    let source = SourceFile {
        variant_id: variant_id.clone(),
        rule_id: "e2e".into(),
        raw_path: "<home>/e2e/save.dat".into(),
        relative_path: "save.dat".into(),
        absolute_path: path.to_string_lossy().into_owned(),
        hash: sha256(content),
        size_bytes: content.len() as u64,
        last_modified_at: "2026-01-01T00:00:00.000Z".into(),
        local_bindings: LocalBindings {
            environment_id: "e2e".into(),
            root_id: "home".into(),
            prefix_generation_id: None,
            concrete_user_segment: String::new(),
            concrete_path: path.to_string_lossy().into_owned(),
        },
        confidence: "high".into(),
        provenance: Vec::new(),
        state_metadata: None,
    };
    let variants = vec![SnapshotVariant {
        variant_id,
        kind: "default".into(),
        steam_id64: None,
        concrete_folder_id: None,
    }];
    let files = vec![source.snapshot_file()];
    let aggregate_hash = snapshot::aggregate_hash(&variants, &files).expect("hash");
    LocalSnapshot {
        game_id: game.clone(),
        manifest_key: None,
        rule_source_revision: "e2e".into(),
        discovery_engine_version: 1,
        coverage: Vec::new(),
        variants,
        files,
        source_files: vec![source],
        aggregate_hash,
        environment_id: "e2e".into(),
        path_context: PathContext {
            shop: game.shop.clone(),
            object_id: game.object_id.clone(),
            platform: "linux".into(),
            home_dir: dir.to_string_lossy().into_owned(),
            documents_dir: None,
            app_data_dir: None,
            executable_path: None,
            wine_prefix_path: None,
            steam_path: None,
            store_user_context: Default::default(),
        },
        custom_path_raw_paths: Vec::new(),
    }
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_snapshot_keeps_its_id_across_commits_and_restores_its_bytes() {
    let Some(env) = e2e::setup("cloud-v2") else {
        return;
    };
    let ctx = Ctx {
        db: env.db.clone(),
        api: env.api.clone(),
        user_data: env.dir.join("user-data"),
        temp_dir: env.dir.join("temp"),
        is_game_running: Box::new(|_| false),
        emit: Box::new(|_| {}),
    };
    let game = GameId::new("steam", "e2e-480");
    let first = local(&env.dir, &game, b"first save");
    let committed = upload::create_remote_snapshot(
        &ctx,
        &game,
        &first,
        None,
        &CreateOptions {
            base_version: 0,
            skip_anchor: true,
            ..Default::default()
        },
        None,
    )
    .expect("first commit");
    assert_eq!(committed.version, 1);

    // a second save replaces the first under the same snapshot id
    let second = local(&env.dir, &game, b"second save, longer");
    let replaced = upload::create_remote_snapshot(
        &ctx,
        &game,
        &second,
        None,
        &CreateOptions {
            base_version: committed.version,
            skip_anchor: true,
            ..Default::default()
        },
        None,
    )
    .expect("second commit");
    assert_eq!(replaced.id, committed.id, "the snapshot id changed");
    assert_eq!(replaced.version, 2);

    // a stale base version is refused, not applied over the newer save
    let stale = upload::create_remote_snapshot(
        &ctx,
        &game,
        &local(&env.dir, &game, b"stale"),
        None,
        &CreateOptions {
            base_version: committed.version,
            skip_anchor: true,
            ..Default::default()
        },
        None,
    );
    assert!(stale.is_err());

    let listed = remote::list_snapshots(&ctx, &game).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, committed.id);
    assert_eq!(listed[0].aggregate_hash, second.aggregate_hash);

    // the manifest and the download URLs pass the launcher's validators,
    // and the bytes hash back to the manifest
    let manifest =
        remote::restore_manifest(&ctx, &SnapshotRef::from(&listed[0])).expect("manifest");
    assert_eq!(manifest.files.len(), 1);
    let urls = remote::download_urls(&ctx, &listed[0].id).expect("download urls");
    assert_eq!(urls.len(), 1);
    let bytes = reqwest::blocking::get(&urls[0].1)
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())
        .expect("download");
    assert_eq!(sha256(&bytes), manifest.files[0].hash);
    assert_eq!(&bytes[..], b"second save, longer");
}
