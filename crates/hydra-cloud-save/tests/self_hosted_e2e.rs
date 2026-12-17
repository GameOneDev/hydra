//! Fork: cloud saves v2 against a running hydra-server (`#[ignore]`; see
//! hydra-core's `tests/support/self_hosted_e2e.rs` for how to run them).

#[path = "../../hydra-core/tests/support/self_hosted_e2e.rs"]
mod e2e;

use hydra_cloud_save::context::PathContext;
use hydra_cloud_save::manager::{self, LocalRestore};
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

fn ctx(env: &e2e::Env) -> Ctx {
    Ctx {
        db: env.db.clone(),
        api: env.api.clone(),
        user_data: env.dir.join("user-data"),
        temp_dir: env.dir.join("temp"),
        is_game_running: Box::new(|_| false),
        emit: Box::new(|_| {}),
    }
}

fn commit(ctx: &Ctx, env: &e2e::Env, game: &GameId, content: &[u8], base_version: u64) -> u64 {
    upload::create_remote_snapshot(
        ctx,
        game,
        &local(&env.dir, game, content),
        None,
        &CreateOptions {
            base_version,
            skip_anchor: true,
            ..Default::default()
        },
        None,
    )
    .expect("commit")
    .version
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn the_manager_restores_and_deletes_kept_versions() {
    let Some(env) = e2e::setup("cloud-manager") else {
        return;
    };
    let ctx = ctx(&env);
    let game = GameId::new("steam", "e2e-manager");
    let first = commit(&ctx, &env, &game, b"one", 0);
    commit(&ctx, &env, &game, b"two", first);

    let mine = |list: Vec<manager::ManagedSnapshot>| -> Vec<manager::ManagedSnapshot> {
        list.into_iter().filter(|s| s.game == game).collect()
    };
    let listed = mine(manager::list_all(&ctx).expect("list all"));
    assert_eq!(
        listed.len(),
        2,
        "start the server with HYDRA_AUTO_DELETE_SAVES=false: {listed:?}"
    );
    let current = listed.iter().find(|s| !s.retained).expect("current");
    let kept = listed.iter().find(|s| s.retained).expect("kept");
    assert_eq!((current.version, kept.version), (2, 1));

    // the kept version comes back under the current id with a new version;
    // the game isn't in this library, so this device follows later
    let restored = manager::restore_retained(&ctx, &game, &kept.id).expect("restore");
    assert_eq!(restored.snapshot_id, current.id);
    assert_eq!(restored.version, 3);
    assert_eq!(restored.local, LocalRestore::Pending);
    let active = remote::list_snapshots(&ctx, &game).expect("list");
    assert_eq!(active[0].id, current.id);
    assert_eq!(active[0].version, 3);
    let content = remote::restore_manifest(&ctx, &SnapshotRef::from(&active[0])).expect("manifest");
    assert_eq!(
        content.files[0].hash,
        sha256(b"one"),
        "not the kept save's bytes"
    );

    // the replaced version was kept in turn; deleting it leaves the current
    let listed = mine(manager::list_all(&ctx).expect("list all"));
    let kept: Vec<_> = listed.iter().filter(|s| s.retained).collect();
    assert_eq!(kept.len(), 1, "{listed:?}");
    manager::delete_retained(&ctx, &kept[0].id).expect("delete kept");
    // the current one isn't a kept version
    assert!(manager::delete_retained(&ctx, &current.id).is_err());
    let listed = mine(manager::list_all(&ctx).expect("list all"));
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].retained);

    // a custom location the cloud listed is kept for the next sync
    let key = hydra_cloud_save::custom_path_store::storage_key_for(&ctx, &game).unwrap();
    let custom = hydra_db::keys::CLOUD_SAVE_CUSTOM_PATHS;
    ctx.db
        .put_in(
            custom,
            &key,
            &serde_json::json!([{"rawPath": "<custom>/e2e", "syncState": "confirmed"}]),
        )
        .unwrap();
    manager::delete_current(&ctx, &game).expect("delete current");
    assert!(mine(manager::list_all(&ctx).expect("list all")).is_empty());
    let entries = ctx.db.get_in::<serde_json::Value>(custom, &key).unwrap();
    assert_eq!(entries[0]["syncState"], "pending", "{entries}");
}

#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn the_manager_unpins_and_deletes_v1_backups() {
    let Some(env) = e2e::setup("cloud-legacy") else {
        return;
    };
    let ctx = ctx(&env);
    // a v4 launcher's backup (v5 makes none)
    let created = env
        .api
        .post(
            "/profile/games/artifacts",
            &serde_json::json!({
                "artifactLengthInBytes": 4, "shop": "steam", "objectId": "e2e-legacy",
                "hostname": "v4-pc", "label": "before the boss",
            }),
            hydra_core::api::Options::default(),
        )
        .expect("create");
    let id = created["id"].as_str().expect("id").to_string();
    // listed once its bytes are in
    reqwest::blocking::Client::new()
        .put(created["uploadUrl"].as_str().expect("upload url"))
        .body(b"tar!".to_vec())
        .send()
        .and_then(|r| r.error_for_status())
        .expect("upload");
    env.api
        .put(
            &format!("/profile/games/artifacts/{id}/freeze"),
            &serde_json::Value::Null,
            hydra_core::api::Options::default(),
        )
        .expect("pin");

    let find = || {
        manager::list_legacy(&ctx)
            .expect("list")
            .into_iter()
            .find(|a| a.id == id)
    };
    let backup = find().expect("listed");
    assert!(backup.frozen);
    assert_eq!(backup.label.as_deref(), Some("before the boss"));
    assert_eq!(backup.game, GameId::new("steam", "e2e-legacy"));

    manager::unfreeze_legacy(&ctx, &id).expect("unpin");
    assert!(!find().expect("still listed").frozen);
    manager::delete_legacy(&ctx, &id).expect("delete");
    assert!(find().is_none());
}

/// A v4 backup tar: `<title>/mapping.yaml` and the files under their drive.
#[cfg(target_os = "linux")]
fn legacy_tar(title: &str, files: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let mut mapping = String::from(
        "name: e2e\ndrives:\n  drive-C: \"C:\"\nbackups:\n  - name: \".\"\n    files:\n",
    );
    let mut tar = tar::Builder::new(Vec::new());
    let mut add = |path: String, bytes: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, path, bytes)
            .expect("tar entry");
    };
    for (key, stored, bytes) in files {
        mapping.push_str(&format!(
            "      \"{key}\":\n        hash: x\n        size: 1\n"
        ));
        add(format!("{title}/{stored}"), bytes);
    }
    add(format!("{title}/mapping.yaml"), mapping.as_bytes());
    tar.into_inner().expect("tar")
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a running hydra-server and the stub official API"]
fn a_v1_backup_made_on_windows_is_restored_into_the_games_prefix() {
    use hydra_cloud_save::legacy_restore;

    let Some(env) = e2e::setup("cloud-legacy-restore") else {
        return;
    };
    let ctx = ctx(&env);
    let game = GameId::new("steam", "e2e-legacy-restore");
    // the game's prefix, with its user "me"
    let prefix = env.dir.join("prefix");
    std::fs::create_dir_all(prefix.join("drive_c/users/me")).unwrap();
    std::fs::write(
        prefix.join("user.reg"),
        "[Volatile Environment]\n\"USERPROFILE\"=\"C:\\\\users\\\\me\"\n",
    )
    .unwrap();
    let record = serde_json::json!({
        "title": "E2E legacy restore", "shop": "steam", "objectId": "e2e-legacy-restore",
        "isDeleted": false, "winePrefixPath": prefix.to_string_lossy(),
    });
    ctx.put_game(&game, &record).unwrap();
    // an older save is replaced
    let save = prefix.join("drive_c/users/me/AppData/Roaming/E2E/slot1.sav");
    std::fs::create_dir_all(save.parent().unwrap()).unwrap();
    std::fs::write(&save, b"newer").unwrap();

    let bytes = legacy_tar(
        "e2e-legacy-restore",
        &[
            (
                "C:/Users/old/AppData/Roaming/E2E/slot1.sav",
                "drive-C/Users/old/AppData/Roaming/E2E/slot1.sav",
                b"from the backup",
            ),
            // outside the profiles: refused
            ("C:/Windows/e2e.ini", "drive-C/Windows/e2e.ini", b"no"),
        ],
    );
    let created = env
        .api
        .post(
            "/profile/games/artifacts",
            &serde_json::json!({
                "artifactLengthInBytes": bytes.len(), "shop": "steam",
                "objectId": "e2e-legacy-restore", "hostname": "v4-pc",
                "homeDir": "C:\\Users\\old",
            }),
            hydra_core::api::Options::default(),
        )
        .expect("create");
    reqwest::blocking::Client::new()
        .put(created["uploadUrl"].as_str().expect("upload url"))
        .body(bytes)
        .send()
        .and_then(|r| r.error_for_status())
        .expect("upload");

    let restored =
        legacy_restore::restore(&ctx, &game, created["id"].as_str().unwrap()).expect("restore");
    assert_eq!(
        restored,
        legacy_restore::Restored {
            files: 1,
            skipped: 1
        }
    );
    assert_eq!(std::fs::read(&save).unwrap(), b"from the backup");
    assert!(!prefix.join("drive_c/Windows/e2e.ini").exists());
    // the unpacked copy is gone
    assert!(std::fs::read_dir(&ctx.temp_dir)
        .map(|d| d.count() == 0)
        .unwrap_or(true));
}
