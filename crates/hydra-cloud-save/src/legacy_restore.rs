//! Fork: restoring a v1 backup (a Hydra 4 "cloud backup", capability
//! `cloud-saves-legacy`), as v4's download-game-artifact did. The backup
//! is a plain tar of a Ludusavi backup folder: `<title>/mapping.yaml` lists
//! each saved file under the path it came from, and `drives` says which
//! folder of the backup holds each drive. The files go back to those paths,
//! with the home folder and Wine prefix of the device that made the backup
//! replaced by this device's.
//!
//! Server-supplied paths are not trusted: a file goes back only under this
//! user's home folder or the game's Wine prefix, and only from inside the
//! unpacked backup. Anything else is skipped and counted.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use hydra_core::api::Options;
use serde::Deserialize;
use serde_json::Value;

use crate::ctx::Ctx;
use crate::error::{fail, Error, Result};
use crate::model::GameId;

/// Ludusavi's `mapping.yaml` (the parts the restore reads).
#[derive(Debug, Default, Deserialize)]
pub struct Mapping {
    #[serde(default)]
    pub backups: Vec<MappedBackup>,
    /// Backup folder name to drive (`drive-C: "C:"`, `drive-0: ""`).
    #[serde(default)]
    pub drives: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MappedBackup {
    /// The original path of each file (the values are its hash and size).
    #[serde(default)]
    pub files: BTreeMap<String, serde_yaml_ng::Value>,
}

pub fn parse_mapping(text: &str) -> Result<Mapping> {
    serde_yaml_ng::from_str(text).map_err(|e| Error::new(format!("Invalid mapping.yaml: {e}")))
}

/// `/` separators, `.` and `..` folded (v4's normalizePath).
fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// `pattern` replaced once, as JavaScript's `replace` (an empty pattern
/// inserts at the start).
fn replace_once(text: &str, pattern: &str, with: &str) -> String {
    text.replacen(pattern, with, 1)
}

/// Where the backup's paths go on this device.
#[derive(Clone, Debug)]
pub struct Remap {
    /// The profile folder of the device that made the backup (its
    /// Windows-like path: `C:/Users/name`).
    pub artifact_home: String,
    /// The Wine prefix it was made in (Linux), stripped from its paths.
    pub artifact_prefix: Option<String>,
    /// This device's profile folder (on Linux, inside the game's prefix).
    pub home: String,
    /// This device's public profile (`C:/Users/Public`, or the prefix's).
    pub public: String,
}

const PUBLIC_PROFILE: &str = "C:/Users/Public";

impl Remap {
    /// The original path of a file, for this device (v4's order).
    pub fn destination(&self, key: &str) -> String {
        let mut path = key.to_string();
        if let Some(prefix) = self.artifact_prefix.as_deref().filter(|p| !p.is_empty()) {
            let prefix = if prefix.ends_with('/') {
                prefix.to_string()
            } else {
                format!("{prefix}/")
            };
            path = replace_once(&path, &prefix, "");
        }
        path = replace_once(&path, "drive_c", "C:");
        if !self.artifact_home.is_empty() {
            path = replace_once(&path, &self.artifact_home, &self.home);
        }
        replace_once(&path, PUBLIC_PROFILE, &self.public)
    }
}

/// Where a file of the mapping sits in the unpacked backup (`None` when
/// it would leave the backup's folder).
pub fn source(game_dir: &Path, key: &str, drives: &BTreeMap<String, String>) -> Option<PathBuf> {
    let relative = drives
        .iter()
        .fold(key.to_string(), |path, (folder, drive)| {
            replace_once(&path, drive, folder)
        });
    let relative = Path::new(&relative);
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(game_dir.join(relative))
}

/// `path` is absolute, walks no `..`, and is under one of `roots`.
pub fn allowed(path: &Path, roots: &[PathBuf]) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        && roots
            .iter()
            .any(|root| root.is_absolute() && path.starts_with(root) && path != root)
}

/// What a restore did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub files: usize,
    /// Files whose path wasn't safe or wasn't in the backup.
    pub skipped: usize,
}

/// The moves a mapping calls for: `(source, destination)`, plus how many
/// files were refused.
pub fn plan(
    game_dir: &Path,
    mapping: &Mapping,
    remap: &Remap,
    roots: &[PathBuf],
) -> (Vec<(PathBuf, PathBuf)>, usize) {
    let mut moves = Vec::new();
    let mut skipped = 0;
    for backup in &mapping.backups {
        for key in backup.files.keys() {
            let destination = PathBuf::from(remap.destination(key));
            match source(game_dir, key, &mapping.drives) {
                Some(source) if allowed(&destination, roots) => moves.push((source, destination)),
                _ => {
                    log::warn!("[Cloud Save] v1 restore: skipped {key}");
                    skipped += 1;
                }
            }
        }
    }
    (moves, skipped)
}

/// The folder holding `mapping.yaml` (the backup's game folder, one or two
/// levels down: `./<title>/` or `<title>/`).
fn game_folder(root: &Path) -> Option<PathBuf> {
    let mut queue = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = queue.pop() {
        if dir.join("mapping.yaml").is_file() {
            return Some(dir);
        }
        if depth < 2 {
            for entry in std::fs::read_dir(&dir).ok()?.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    queue.push((entry.path(), depth + 1));
                }
            }
        }
    }
    None
}

/// Where `path` really is: its deepest existing folder with the links
/// resolved, then the rest of it (`None` when nothing of it resolves).
fn resolved(path: &Path) -> Option<PathBuf> {
    let mut existing = path;
    let mut rest = Vec::new();
    while std::fs::symlink_metadata(existing).is_err() {
        rest.push(existing.file_name()?);
        existing = existing.parent()?;
    }
    let mut real = existing.canonicalize().ok()?;
    real.extend(rest.iter().rev());
    Some(real)
}

/// The folder a file goes to is really under one of `real_roots` (a link
/// on the way, such as a prefix's `dosdevices/z:`, can't lead out). Not on
/// Windows: no Wine links there, and a junctioned Documents is the user's.
fn really_allowed(destination: &Path, real_roots: &[PathBuf]) -> bool {
    if cfg!(windows) {
        return true;
    }
    let (Some(parent), Some(name)) = (destination.parent(), destination.file_name()) else {
        return false;
    };
    resolved(parent).is_some_and(|parent| allowed(&parent.join(name), real_roots))
}

/// Puts one file in place, replacing what is there in one step (a copy
/// next to it, then a rename over it). `Ok(false)`: skipped.
fn put(source: &Path, destination: &Path, unpacked: &Path, real_roots: &[PathBuf]) -> Result<bool> {
    let io = |e: std::io::Error| Error::new(format!("{}: {e}", destination.display()));
    // a regular file of the backup, not a link out of it
    let Ok(meta) = std::fs::symlink_metadata(source) else {
        return Ok(false);
    };
    let inside = source
        .canonicalize()
        .is_ok_and(|real| real.starts_with(unpacked));
    if !meta.is_file() || !inside {
        return Ok(false);
    }
    if std::fs::symlink_metadata(destination).is_ok_and(|m| m.is_dir())
        || !really_allowed(destination, real_roots)
    {
        log::warn!("[Cloud Save] v1 restore: skipped {}", destination.display());
        return Ok(false);
    }
    let (Some(parent), Some(name)) = (destination.parent(), destination.file_name()) else {
        return Ok(false);
    };
    std::fs::create_dir_all(parent).map_err(io)?;
    let staged = parent.join(format!(".{}.hydra-restore", name.to_string_lossy()));
    let _ = std::fs::remove_file(&staged);
    let result = std::fs::copy(source, &staged).and_then(|_| std::fs::rename(&staged, destination));
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result.map_err(io)?;
    Ok(true)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A Windows path (`C:/...`): the backup came from Windows or a Wine prefix.
fn windows_like(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

/// The game's Wine prefix (its own, else the default one), also when
/// it has no `.exe` set yet (v4 used the prefix either way).
fn game_prefix(ctx: &Ctx, game: &GameId) -> Result<Option<String>> {
    let prefix = |overrides| {
        crate::context::game_context(ctx, game, overrides)
            .map(|context| context.path_context.wine_prefix_path)
    };
    if let Some(prefix) = prefix(None)? {
        return Ok(Some(prefix));
    }
    prefix(Some(&crate::context::Overrides {
        executable_path: Some("hydra-legacy-restore.exe".into()),
        ..Default::default()
    }))
}

/// This device's side of the remap, and the folders a file may go to.
fn local_remap(ctx: &Ctx, game: &GameId, answer: &Value) -> Result<(Remap, Vec<PathBuf>)> {
    let home = dirs::home_dir().ok_or_else(|| Error::new("No home folder"))?;
    let artifact_home = text(answer, "homeDir")
        .map(|h| normalize(&h))
        .unwrap_or_default();
    let artifact_prefix = text(answer, "winePrefixPath");
    let mut roots = vec![home.clone()];
    let windows_backup = windows_like(&artifact_home) || artifact_prefix.is_some();
    if windows_backup && !cfg!(target_os = "linux") && !cfg!(windows) {
        // no Wine here: nothing would read the files
        return fail("cloud_save_legacy_restore_unsupported_platform");
    }
    let (local_home, public) = if cfg!(target_os = "linux") && windows_backup {
        // as v4: a Windows backup goes into the game's prefix
        let Some(prefix) = game_prefix(ctx, game)? else {
            return fail("cloud_save_legacy_restore_needs_prefix");
        };
        let Some(profile) = crate::custom_path::wine_user_profile_path(&prefix) else {
            return fail("cloud_save_legacy_restore_needs_prefix");
        };
        roots.push(PathBuf::from(&prefix));
        (
            profile,
            format!("{}/drive_c/users/Public", prefix.trim_end_matches('/')),
        )
    } else {
        if cfg!(windows) {
            roots.push(PathBuf::from(PUBLIC_PROFILE));
        }
        (
            normalize(&home.to_string_lossy()),
            PUBLIC_PROFILE.to_string(),
        )
    };
    let remap = Remap {
        artifact_home,
        artifact_prefix,
        home: local_home,
        public,
    };
    // as given and with links resolved (the profile comes resolved)
    let real: Vec<PathBuf> = roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
    roots.extend(real);
    Ok((remap, roots))
}

/// Downloads a v1 backup and puts its files back. The game must not be
/// running; its v2 cloud save (if any) is left alone: the next sync sees
/// the restored files as local changes. Worker threads.
pub fn restore(ctx: &Ctx, game: &GameId, artifact_id: &str) -> Result<Restored> {
    crate::manager::server_only()?;
    crate::manager::dry_run(&format!("v1 backup restore {artifact_id}"))?;
    ctx.assert_subscription()?;
    if ctx.game_running(game) {
        return fail("cloud_save_game_running");
    }
    if ctx.cloud_save_game(game).is_none() {
        return fail("cloud_save_legacy_restore_not_in_library");
    }
    crate::sync::run_exclusive(game, &format!("legacy-restore:{artifact_id}"), || {
        let answer = ctx.api.post(
            &format!(
                "/profile/games/artifacts/{}/download",
                crate::manager::segment(artifact_id)?
            ),
            &Value::Null,
            Options::default(),
        )?;
        let Some(url) = text(&answer, "downloadUrl") else {
            return fail("Invalid backup download response");
        };
        let (remap, roots) = local_remap(ctx, game, &answer)?;
        let work = ctx.temp_dir.join(format!(
            "legacy-restore-{}",
            crate::manager::segment(artifact_id)?
        ));
        let _ = std::fs::remove_dir_all(&work);
        let unpacked = work.join("backup");
        std::fs::create_dir_all(&unpacked).map_err(|e| Error::new(e.to_string()))?;
        let result = (|| -> Result<Restored> {
            download_and_unpack(&url, &work.join("backup.tar"), &unpacked)?;
            let unpacked = unpacked
                .canonicalize()
                .map_err(|e| Error::new(e.to_string()))?;
            let Some(folder) = game_folder(&unpacked) else {
                return fail("The backup has no mapping.yaml");
            };
            let yaml = std::fs::read_to_string(folder.join("mapping.yaml"))
                .map_err(|e| Error::new(e.to_string()))?;
            let mapping = parse_mapping(&yaml)?;
            let (moves, mut skipped) = plan(&folder, &mapping, &remap, &roots);
            let real_roots: Vec<PathBuf> =
                roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
            let mut files = 0;
            for (source, destination) in moves {
                if ctx.game_running(game) {
                    return fail("cloud_save_game_running");
                }
                if put(&source, &destination, &unpacked, &real_roots)? {
                    files += 1;
                } else {
                    skipped += 1;
                }
            }
            log::info!(
                "[Cloud Save] v1 backup {artifact_id} restored for {}:{}: {files} files, {skipped} skipped",
                game.shop,
                game.object_id
            );
            Ok(Restored { files, skipped })
        })();
        let _ = std::fs::remove_dir_all(&work);
        result
    })
}

/// The signed URL needs no auth (and must not get the user's token).
fn download_and_unpack(url: &str, tar: &Path, into: &Path) -> Result<()> {
    hydra_core::self_hosted::probe::ensure_crypto_provider();
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30 * 60))
        .build()
        .map_err(|e| Error::new(e.to_string()))?;
    let mut response = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::new(format!("Backup download failed: {}", e.without_url())))?;
    let mut file = std::fs::File::create(tar).map_err(|e| Error::new(e.to_string()))?;
    response
        .copy_to(&mut file)
        .map_err(|e| Error::new(format!("Backup download failed: {}", e.without_url())))?;
    drop(file);
    let file = std::fs::File::open(tar).map_err(|e| Error::new(e.to_string()))?;
    // `unpack` refuses entries that would land outside `into`; the mask
    // keeps the archive's modes from making saves writable by others
    let mut archive = tar::Archive::new(file);
    archive.set_mask(0o022);
    archive
        .unpack(into)
        .map_err(|e| Error::new(format!("Invalid backup archive: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS_MAPPING: &str = r#"
name: "620"
drives:
  drive-C: "C:"
backups:
  - name: "."
    when: "2024-05-01T10:00:00Z"
    files:
      "C:/Users/old/AppData/Roaming/Game/save1.dat":
        hash: abc
        size: 3
      "C:/Users/Public/Documents/Game/shared.dat":
        hash: def
        size: 3
      "C:/Program Files/Game/config.ini":
        hash: ghi
        size: 3
"#;

    fn windows() -> Remap {
        Remap {
            artifact_home: "C:/Users/old".into(),
            artifact_prefix: None,
            home: "/home/me/.wine-620/drive_c/users/me".into(),
            public: "/home/me/.wine-620/drive_c/users/Public".into(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_windows_backup_goes_into_this_devices_prefix() {
        let mapping = parse_mapping(WINDOWS_MAPPING).unwrap();
        let game_dir = Path::new("/tmp/unpacked/620");
        let roots = [PathBuf::from("/home/me")];
        let (moves, skipped) = plan(game_dir, &mapping, &windows(), &roots);
        assert_eq!(
            moves,
            vec![
                (
                    game_dir.join("drive-C/Users/Public/Documents/Game/shared.dat"),
                    PathBuf::from(
                        "/home/me/.wine-620/drive_c/users/Public/Documents/Game/shared.dat"
                    ),
                ),
                (
                    game_dir.join("drive-C/Users/old/AppData/Roaming/Game/save1.dat"),
                    PathBuf::from(
                        "/home/me/.wine-620/drive_c/users/me/AppData/Roaming/Game/save1.dat"
                    ),
                ),
            ]
        );
        // a path outside the profiles stays where it was: refused
        assert_eq!(skipped, 1);
    }

    #[test]
    fn a_backup_made_in_a_wine_prefix_loses_that_prefix() {
        let remap = Remap {
            artifact_home: "C:/users/steamuser".into(),
            artifact_prefix: Some("/home/old/Games/prefix".into()),
            home: "C:/Users/me".into(),
            public: PUBLIC_PROFILE.into(),
        };
        assert_eq!(
            remap.destination("/home/old/Games/prefix/drive_c/users/steamuser/Saved Games/x.sav"),
            "C:/Users/me/Saved Games/x.sav"
        );
    }

    #[test]
    fn a_linux_backup_maps_its_root_drive() {
        let drives = BTreeMap::from([("drive-0".to_string(), String::new())]);
        assert_eq!(
            source(Path::new("/u/620"), "/home/old/.local/share/g/s", &drives),
            Some(PathBuf::from("/u/620/drive-0/home/old/.local/share/g/s"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn paths_that_walk_out_are_refused() {
        let drives = BTreeMap::from([("drive-C".to_string(), "C:".to_string())]);
        // out of the backup
        assert_eq!(
            source(Path::new("/u/620"), "C:/../../etc/passwd", &drives),
            None
        );
        let roots = [PathBuf::from("/home/me")];
        for path in [
            "/home/me/../../etc/passwd",
            "/etc/passwd",
            "relative/file",
            "C:/Windows/system.ini",
            "/home/me",
            "/home/meow/file",
        ] {
            assert!(!allowed(Path::new(path), &roots), "{path}");
        }
        assert!(allowed(Path::new("/home/me/.local/x"), &roots));
        let remap = Remap {
            artifact_home: "C:/Users/old".into(),
            ..windows()
        };
        // a home rewrite can't smuggle `..` past the check
        let mapping = parse_mapping(
            "drives: {drive-C: 'C:'}\nbackups: [{files: {'C:/Users/old/../../../etc/x': {}}}]",
        )
        .unwrap();
        let (moves, skipped) = plan(Path::new("/u/620"), &mapping, &remap, &roots);
        assert!(moves.is_empty());
        assert_eq!(skipped, 1);
    }

    #[test]
    fn windows_paths_are_told_apart() {
        assert!(windows_like("C:/Users/old"));
        assert!(!windows_like("/home/old"));
        assert!(!windows_like(""));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_allowed_folders_is_refused() {
        // resolved: macOS's temp folder is behind a link
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("hydra-v1-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        let outside = dir.join("outside");
        std::fs::create_dir_all(home.join("pfx")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        // as a prefix's dosdevices/z: -> /
        std::os::unix::fs::symlink(&outside, home.join("pfx/z")).unwrap();
        let roots = [home.canonicalize().unwrap()];
        let backup = dir.join("backup");
        std::fs::create_dir_all(&backup).unwrap();
        let source = backup.join("save");
        std::fs::write(&source, b"new").unwrap();
        let unpacked = backup.canonicalize().unwrap();

        let escaping = home.join("pfx/z/evil");
        assert!(allowed(&escaping, &roots), "only the real path tells");
        assert!(!put(&source, &escaping, &unpacked, &roots).unwrap());
        assert!(!outside.join("evil").exists());

        // a save in a new folder replaces nothing; an existing one is replaced
        let save = home.join("pfx/drive_c/save.dat");
        assert!(put(&source, &save, &unpacked, &roots).unwrap());
        std::fs::write(&source, b"newer").unwrap();
        assert!(put(&source, &save, &unpacked, &roots).unwrap());
        assert_eq!(std::fs::read(&save).unwrap(), b"newer");
        assert!(!home.join("pfx/drive_c/.save.dat.hydra-restore").exists());
        // a folder where the file should go is left alone
        std::fs::create_dir_all(home.join("pfx/folder")).unwrap();
        assert!(!put(&source, &home.join("pfx/folder"), &unpacked, &roots).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_server_home_is_normalized() {
        assert_eq!(normalize("C:\\Users\\old\\"), "C:/Users/old");
        assert_eq!(normalize("/home/a/./b/../c"), "/home/a/c");
    }
}
