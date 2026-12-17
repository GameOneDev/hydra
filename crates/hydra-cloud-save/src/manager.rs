//! Fork: the Cloud Save Manager (settings, "Cloud saves"): every cloud save
//! a self-hosted server keeps for the account, across games, as v4's
//! settings-context-cloud-saves did.
//!
//! - v2: the current snapshot of each game and the older versions the
//!   server kept (`GET /profile/cloud-saves/all-snapshots`). Delete the
//!   current one (as the game page's remote delete does, then the local
//!   state forgets it), delete a kept version, restore a kept version.
//! - v1 (legacy backups, `cloud-saves-legacy`): list, delete, unpin. v5
//!   makes no new ones.
//!
//! Server only: the routes are fork-only (the router refuses them without
//! a server), and the manager sends nothing to official Hydra.

use hydra_core::api::Options;
use serde_json::Value;

use crate::ctx::Ctx;
use crate::error::{fail, Error, Result};
use crate::model::{CloudSaveState, GameId, SyncTrigger};
use crate::{actions, anchors, custom_path_store, sync};

/// A v2 snapshot the server keeps.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagedSnapshot {
    pub id: String,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub file_count: i64,
    pub total_size_bytes: i64,
    pub game: GameId,
    pub hostname: Option<String>,
    pub game_name: Option<String>,
    pub game_cover_url: Option<String>,
    /// An older version the server kept (else the save being synced).
    pub retained: bool,
}

/// A v1 backup.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagedArtifact {
    pub id: String,
    pub label: Option<String>,
    pub created_at: String,
    pub size_bytes: i64,
    pub hostname: Option<String>,
    pub frozen: bool,
    pub game: GameId,
    pub game_name: Option<String>,
    pub game_cover_url: Option<String>,
}

/// What restoring a kept version did on this device.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalRestore {
    /// The restored version is on this device.
    Applied,
    /// This device's saves changed too: the game page asks which to keep.
    Conflict,
    /// The cloud has it; this device follows on its next sync (the game is
    /// running, isn't in the library, or has no executable).
    Pending,
    /// The cloud has it; syncing this device failed.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RestoreOutcome {
    pub snapshot_id: String,
    pub version: i64,
    pub local: LocalRestore,
}

pub(crate) fn server_only() -> Result<()> {
    if !hydra_core::self_hosted::is_enabled() {
        return fail("cloud_save_manager_needs_server");
    }
    Ok(())
}

/// A server id as one path segment, percent-encoded (an id that would
/// walk the path is refused).
pub(crate) fn segment(value: &str) -> Result<String> {
    if matches!(value, "" | "." | "..") {
        return fail("Invalid cloud save id");
    }
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    Ok(out)
}

fn text(item: &Value, key: &str) -> Option<String> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn int(item: &Value, key: &str) -> Option<i64> {
    item.get(key).and_then(Value::as_i64)
}

/// One entry of all-snapshots; `None` when a key is missing (the entry is
/// skipped, the rest still show).
fn parse_snapshot(item: &Value) -> Option<ManagedSnapshot> {
    let retained = match item.get("status").and_then(Value::as_str) {
        Some("current") => false,
        Some("retained") => true,
        _ => return None,
    };
    Some(ManagedSnapshot {
        id: text(item, "id")?,
        version: int(item, "version")?,
        created_at: text(item, "createdAt")?,
        updated_at: text(item, "updatedAt").unwrap_or_default(),
        file_count: int(item, "fileCount").unwrap_or(0),
        total_size_bytes: int(item, "totalSizeBytes").unwrap_or(0),
        // a recompilation's objectId is stored as `<id>:<slug>`, the local
        // key's form
        game: GameId::new(&text(item, "shop")?, &text(item, "objectId")?),
        hostname: text(item, "hostname"),
        game_name: text(item, "gameName"),
        game_cover_url: text(item, "gameCoverUrl"),
        retained,
    })
}

pub fn parse_snapshots(value: &Value) -> Result<Vec<ManagedSnapshot>> {
    let Value::Array(items) = value else {
        return fail("Invalid snapshots response");
    };
    Ok(items.iter().filter_map(parse_snapshot).collect())
}

fn parse_artifact(item: &Value) -> Option<ManagedArtifact> {
    Some(ManagedArtifact {
        id: text(item, "id")?,
        label: text(item, "label"),
        created_at: text(item, "createdAt")?,
        size_bytes: int(item, "artifactLengthInBytes").unwrap_or(0),
        hostname: text(item, "hostname"),
        frozen: item.get("isFrozen").and_then(Value::as_bool) == Some(true),
        game: GameId::new(&text(item, "shop")?, &text(item, "objectId")?),
        game_name: text(item, "gameName"),
        game_cover_url: text(item, "gameCoverUrl"),
    })
}

pub fn parse_artifacts(value: &Value) -> Result<Vec<ManagedArtifact>> {
    let Value::Array(items) = value else {
        return fail("Invalid backups response");
    };
    Ok(items.iter().filter_map(parse_artifact).collect())
}

/// The restore's answer: the restored snapshot keeps the current id, with
/// a new version (v4's readRestoredCloudSaveVersion).
pub fn parse_restored(value: &Value) -> Result<(String, i64)> {
    let id = text(value, "snapshotId");
    let version = int(value, "version").filter(|v| *v >= 1);
    match (id, version) {
        (Some(id), Some(version)) => Ok((id, version)),
        _ => fail("Invalid cloud save restore response"),
    }
}

/// Whether the server offers `feature`, once its first answer is in (an
/// error while it hasn't answered, not an empty list). Worker threads.
fn server_offers(feature: &str) -> Result<bool> {
    let offered = hydra_core::self_hosted::offers_after_probe(feature);
    if !offered && !hydra_core::self_hosted::has_capabilities() {
        return fail("cloud_save_manager_server_unreachable");
    }
    Ok(offered)
}

/// Every v2 snapshot, current and kept (none while the server doesn't
/// offer cloud-saves-v2). Worker threads.
pub fn list_all(ctx: &Ctx) -> Result<Vec<ManagedSnapshot>> {
    server_only()?;
    ctx.assert_subscription()?;
    if !server_offers(hydra_core::self_hosted::cloud_saves::V2)? {
        return Ok(Vec::new());
    }
    let value = ctx.api.get(
        "/profile/cloud-saves/all-snapshots",
        &[],
        Options::default(),
    )?;
    parse_snapshots(&value)
}

/// Every v1 backup (none while the server doesn't offer them). Worker
/// threads.
pub fn list_legacy(ctx: &Ctx) -> Result<Vec<ManagedArtifact>> {
    server_only()?;
    ctx.assert_subscription()?;
    if !server_offers(hydra_core::self_hosted::cloud_saves::LEGACY)? {
        return Ok(Vec::new());
    }
    let value = ctx
        .api
        .get("/profile/games/artifacts", &[], Options::default())?;
    parse_artifacts(&value)
}

pub(crate) fn dry_run(what: &str) -> Result<()> {
    if hydra_core::dry_run::skip_cloud_save(what) {
        return Err(Error::new(hydra_core::dry_run::CLOUD_SAVE_DRY_RUN_ERROR));
    }
    Ok(())
}

/// Deletes a game's current snapshot, then (v4 order) marks its custom
/// locations pending, so the next sync keeps them instead of dropping
/// what the cloud no longer lists, and forgets its anchors: a stale
/// anchor would make the next sync delete the local files (so they are
/// forgotten even when marking the locations fails). The local saves stay.
pub fn delete_current(ctx: &Ctx, game: &GameId) -> Result<()> {
    server_only()?;
    dry_run(&format!(
        "current snapshot deletion of {}:{}",
        game.shop, game.object_id
    ))?;
    ctx.assert_subscription()?;
    sync::run_deletion(game, "delete-remote-game-cloud-save-snapshots", || {
        actions::delete_remote_snapshots(ctx, game)?;
        let pending = custom_path_store::mark_pending(ctx, game);
        anchors::clear(ctx, game)?;
        pending
    })
}

/// Deletes a kept version (the server refuses the current one).
pub fn delete_retained(ctx: &Ctx, snapshot_id: &str) -> Result<()> {
    server_only()?;
    dry_run(&format!("kept version deletion {snapshot_id}"))?;
    ctx.assert_subscription()?;
    ctx.api.delete(
        &format!("/profile/cloud-saves/snapshots/{}", segment(snapshot_id)?),
        Options::default(),
    )?;
    Ok(())
}

/// Restores a kept version in the cloud (it becomes the current snapshot,
/// with the current id and a new version), then syncs this device toward
/// it. The local sync never fails the call: the cloud already changed.
pub fn restore_retained(ctx: &Ctx, game: &GameId, snapshot_id: &str) -> Result<RestoreOutcome> {
    server_only()?;
    dry_run(&format!("kept version restore {snapshot_id}"))?;
    ctx.assert_subscription()?;
    let (snapshot_id, version) = sync::run_exclusive(
        game,
        &format!("restore-cloud-save-version:{snapshot_id}"),
        || {
            let value = ctx.api.post(
                &format!(
                    "/profile/cloud-saves/snapshots/{}/restore",
                    segment(snapshot_id)?
                ),
                &Value::Null,
                Options::default(),
            )?;
            parse_restored(&value)
        },
    )?;
    // outside the gate: the sync takes it. CustomPathRebind is the
    // restore-only direction v4's `version-restore` trigger had.
    let local = local_restore(sync::sync_game(
        ctx,
        game,
        SyncTrigger::CustomPathRebind,
        None,
        None,
        None,
    ));
    if let LocalRestore::Failed(message) = &local {
        log::warn!(
            "[Cloud Save] restored {}:{} v{version} in the cloud; this device's sync failed: {message}",
            game.shop,
            game.object_id
        );
    }
    Ok(RestoreOutcome {
        snapshot_id,
        version,
        local,
    })
}

fn local_restore(result: Result<crate::model::SyncResult>) -> LocalRestore {
    match result {
        Ok(result) if result.final_state == CloudSaveState::Conflict => LocalRestore::Conflict,
        Ok(_) => LocalRestore::Applied,
        Err(error)
            if [
                "cloud_save_game_running",
                "cloud_save_executable_missing",
                "cloud_save_v2_not_available",
            ]
            .iter()
            .any(|code| error.contains(code)) =>
        {
            LocalRestore::Pending
        }
        Err(error) => LocalRestore::Failed(error.to_string()),
    }
}

/// Deletes a v1 backup (pinned ones too: the server allows it).
pub fn delete_legacy(ctx: &Ctx, artifact_id: &str) -> Result<()> {
    server_only()?;
    dry_run(&format!("backup deletion {artifact_id}"))?;
    ctx.assert_subscription()?;
    ctx.api.delete(
        &format!("/profile/games/artifacts/{}", segment(artifact_id)?),
        Options::default(),
    )?;
    Ok(())
}

/// Unpins a v1 backup.
pub fn unfreeze_legacy(ctx: &Ctx, artifact_id: &str) -> Result<()> {
    server_only()?;
    dry_run(&format!("backup unpin {artifact_id}"))?;
    ctx.assert_subscription()?;
    ctx.api.put(
        &format!(
            "/profile/games/artifacts/{}/unfreeze",
            segment(artifact_id)?
        ),
        &Value::Null,
        Options::default(),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CloudSaveState, SyncAction, SyncResult};
    use serde_json::json;

    fn snapshot(status: &str) -> Value {
        json!({
            "id": "s1", "version": 3, "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z", "fileCount": 2, "totalSizeBytes": 10,
            "aggregateHash": "h", "shop": "steam", "objectId": "620",
            "hostname": "pc", "platform": "win32", "gameName": "Portal 2",
            "gameCoverUrl": null, "status": status,
        })
    }

    #[test]
    fn all_snapshots_parse() {
        let mut recompilation = snapshot("retained");
        recompilation["objectId"] = json!("1234:sm64");
        let list = parse_snapshots(&json!([
            snapshot("current"),
            recompilation,
            snapshot("weird"),
            {"id": "x", "status": "current"},
        ]))
        .unwrap();
        assert_eq!(list.len(), 2);
        assert!(!list[0].retained);
        assert_eq!(list[0].game, GameId::new("steam", "620"));
        assert_eq!(list[0].game_name.as_deref(), Some("Portal 2"));
        assert_eq!(list[0].game_cover_url, None);
        assert!(list[1].retained);
        // the recompilation's stored key is the local one
        assert_eq!(list[1].game, GameId::new("steam", "1234:sm64"));
        assert!(parse_snapshots(&Value::Null).is_err());
    }

    #[test]
    fn backups_parse() {
        let list = parse_artifacts(&json!([
            {"id": "a1", "artifactLengthInBytes": 5, "createdAt": "2025-01-01T00:00:00Z",
             "updatedAt": "2025-01-01T00:00:00Z", "hostname": "pc", "downloadCount": 0,
             "label": null, "isFrozen": true, "shop": "steam", "objectId": "620",
             "gameName": null, "gameCoverUrl": null},
            {"id": "a2", "createdAt": "2025-01-01T00:00:00Z", "shop": "steam"},
        ]))
        .unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].frozen);
        assert_eq!(list[0].size_bytes, 5);
        assert_eq!(list[0].label, None);
        assert!(parse_artifacts(&json!({})).is_err());
    }

    #[test]
    fn a_restore_answer_needs_an_id_and_a_version() {
        assert_eq!(
            parse_restored(&json!({"snapshotId": "s1", "version": 4})).unwrap(),
            ("s1".to_string(), 4)
        );
        for bad in [
            json!({"version": 4}),
            json!({"snapshotId": "", "version": 4}),
            json!({"snapshotId": "s1", "version": 0}),
            json!({"snapshotId": "s1", "version": 1.5}),
            json!({"snapshotId": "s1", "version": "4"}),
            Value::Null,
        ] {
            assert!(parse_restored(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_are_encoded_as_one_segment() {
        assert_eq!(segment("abc-123_X.~").unwrap(), "abc-123_X.~");
        assert_eq!(segment("a/b c?d").unwrap(), "a%2Fb%20c%3Fd");
        for walk in ["", ".", ".."] {
            assert!(segment(walk).is_err());
        }
    }

    #[test]
    fn the_local_sync_never_fails_the_restore() {
        let result = |state| SyncResult {
            trigger: SyncTrigger::CustomPathRebind,
            action: SyncAction::Restore,
            initial_state: CloudSaveState::RemoteAhead,
            final_state: state,
            remote_hash: None,
            environment_id: None,
        };
        assert_eq!(
            local_restore(Ok(result(CloudSaveState::Synced))),
            LocalRestore::Applied
        );
        assert_eq!(
            local_restore(Ok(result(CloudSaveState::Conflict))),
            LocalRestore::Conflict
        );
        for code in [
            "cloud_save_game_running",
            "cloud_save_executable_missing",
            "cloud_save_v2_not_available",
        ] {
            assert_eq!(local_restore(Err(Error::new(code))), LocalRestore::Pending);
        }
        assert!(matches!(
            local_restore(Err(Error::new("disk full"))),
            LocalRestore::Failed(_)
        ));
    }

    #[test]
    fn nothing_without_a_server() {
        // the test process sets no server
        assert!(server_only().is_err());
    }
}
