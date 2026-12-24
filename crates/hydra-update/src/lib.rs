//! Hydra's auto-updater.
//!
//! - **Release feed** (first choice): the signed manifests of the newest
//!   stable release and prerelease, with the rollout decided here
//!   ([`releases`]). Fork: its URL is `HYDRA_UPDATE_RELEASES_FEED` at build
//!   time, overridden at run time by the same variable (`off` turns it off);
//!   empty = no release feed. Upstream's default, hydra-api's
//!   `GET /neo/releases`, would install official Hydra over the fork.
//! - **Rollback** ([`health`]): the old files stay until the new build ran a
//!   minute or quit cleanly; one that keeps dying is undone.
//! - **Feed** (fork: the one the fork uses; the fallback when a release feed
//!   is configured and fails): the fork's GitHub releases ([`github`]), one
//!   electron-builder `latest.yml` per release listing every platform's
//!   package, next to the files it names. `HYDRA_UPDATE_FEED_URL` at build
//!   time (or in `.env`; unset = `https://github.com/GameOneDev/hydra/releases/latest/download`),
//!   overridden at run time by the same variable; empty = off.
//! - **Check**: `latest.yml`'s version against ours (semver, no downgrades;
//!   early access also GitHub's pre-releases), then this platform's file,
//!   picked by its name (platform, architecture, kind).
//! - **Verify**: the download's sha512 against `latest.yml` (the fork signs
//!   nothing; `HYDRA_UPDATE_PUBLIC_KEY` only applies to a release feed).
//! - **Download** into `updater/pending` in Hydra's data folder
//!   (`update-info.json`: a finished download is reused), then **stage**:
//!   the Windows zip is unpacked into `updater/staged/<version>`; a Linux
//!   AppImage is staged as it is.
//! - **Install** when the app quits or restarts: Windows swaps the app
//!   folder's files (the running files are renamed out of the way, then
//!   removed by the next start), Linux replaces the AppImage. A restart
//!   starts the new build with `--updated-from <pid>`, which waits for this
//!   process to exit before it takes the single-instance lock.

pub mod apply;
pub mod download;
// fork: the feed is the fork's GitHub releases, one latest.yml for all
pub mod github;
pub mod health;
pub mod manifest;
pub mod pr_builds;
pub mod releases;
pub mod stage;
pub mod verify;

use std::path::{Path, PathBuf};

/// The feed and its key: the build's values, each overridable at run time.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub feed_url: Option<String>,
    pub public_key: Option<Vec<u8>>,
    pub releases_url: Option<String>,
    /// hydra-api's `/neo/releases`.
    pub releases_feed: Option<String>,
}

fn configured(name: &str, built: &str) -> Option<String> {
    let value = std::env::var(name).unwrap_or_else(|_| built.to_string());
    let value = value.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// The release feed's URL: the run-time value (`off` turns it off), else the
/// build's. Fork: never derived from the API URL.
fn releases_feed(runtime: Option<&str>, built: &str) -> Option<String> {
    let value = runtime
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(built.trim());
    (!value.is_empty() && value != "off").then(|| value.to_string())
}

/// Where the updater's health reports go (`HYDRA_UPDATE_HEALTH_URL`, build
/// time, overridable at run time); None = they aren't sent.
pub fn health_url() -> Option<String> {
    configured(
        "HYDRA_UPDATE_HEALTH_URL",
        env!("HYDRA_BUILD_HYDRA_UPDATE_HEALTH_URL"),
    )
}

impl Config {
    pub fn from_env() -> Result<Config, String> {
        let feed_url = configured(
            "HYDRA_UPDATE_FEED_URL",
            env!("HYDRA_BUILD_HYDRA_UPDATE_FEED_URL"),
        );
        let key = configured(
            "HYDRA_UPDATE_PUBLIC_KEY",
            env!("HYDRA_BUILD_HYDRA_UPDATE_PUBLIC_KEY"),
        );
        let releases_url = configured(
            "HYDRA_UPDATE_RELEASES_URL",
            env!("HYDRA_BUILD_HYDRA_UPDATE_RELEASES_URL"),
        );
        let releases_feed = releases_feed(
            std::env::var("HYDRA_UPDATE_RELEASES_FEED").ok().as_deref(),
            env!("HYDRA_BUILD_HYDRA_UPDATE_RELEASES_FEED"),
        );
        Ok(Config {
            releases_feed,
            feed_url,
            public_key: verify::public_key(key.as_deref().unwrap_or_default())?,
            releases_url,
        })
    }

    /// The page the manual-only card opens: the configured one, else the
    /// GitHub release page behind a `releases/latest/download` feed.
    pub fn releases_page(&self) -> Option<String> {
        if let Some(url) = &self.releases_url {
            return Some(url.clone());
        }
        let feed = self.feed_url.as_deref()?.trim_end_matches('/');
        feed.strip_suffix("/download")
            .filter(|page| page.contains("github.com/") && page.ends_with("/releases/latest"))
            .map(str::to_string)
    }
}

/// The update info file: fork, one `latest.yml` per release lists every
/// platform's package ([`github`]).
pub fn channel_file() -> &'static str {
    github::INFO_FILE
}

/// How this copy of the app can be updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Windows: the app folder (`hydra.exe` and its DLLs) is replaced from
    /// the release zip.
    Folder { dir: PathBuf, exe_name: String },
    /// Linux: the AppImage file the app runs from (`$APPIMAGE`).
    AppImage { path: PathBuf },
    /// Only a link to the release page: macOS, a read-only Windows install,
    /// Linux outside an AppImage (.deb, Flatpak), and Hydra's dev builds.
    /// Everything else installs every update: they aren't optional.
    Manual { reason: String },
}

impl Target {
    pub fn can_install(&self) -> bool {
        !matches!(self, Target::Manual { .. })
    }

    /// The release files this target installs, in order of preference
    /// (lowercase extensions). Fork: [`github::kinds`] is the one list.
    pub fn extensions(&self) -> &'static [&'static str] {
        github::kinds(self, github::Platform::current())
    }
}

/// A cargo output folder (`target/debug`): never installed over.
pub fn is_cargo_output(dir: &Path) -> bool {
    dir.join(".fingerprint").is_dir() && dir.join("deps").is_dir()
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".hydra-update-probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Where this copy installs updates. `HYDRA_UPDATE_INSTALL_DIR` (Windows)
/// and `APPIMAGE` (Linux) point the install at a fixture in tests.
pub fn detect_target() -> Target {
    let manual = |reason: &str| Target::Manual {
        reason: reason.into(),
    };
    if cfg!(target_os = "macos") {
        return manual("macOS installs updates from the release page");
    }
    if cfg!(windows) {
        let exe = std::env::current_exe().ok();
        let exe_name = exe
            .as_ref()
            .and_then(|e| e.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "hydra.exe".into());
        let (dir, overridden) = match std::env::var_os("HYDRA_UPDATE_INSTALL_DIR") {
            Some(dir) => (PathBuf::from(dir), true),
            None => match exe.as_ref().and_then(|e| e.parent()) {
                Some(dir) => (dir.to_path_buf(), false),
                None => return manual("no executable path"),
            },
        };
        if !overridden && is_cargo_output(&dir) {
            return manual("development build");
        }
        if !writable(&dir) {
            return manual("the install folder is read-only");
        }
        return Target::Folder { dir, exe_name };
    }
    match std::env::var_os("APPIMAGE") {
        Some(path) if !path.is_empty() => Target::AppImage {
            path: PathBuf::from(path),
        },
        _ => manual("not running from an AppImage"),
    }
}

pub fn running_program() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

/// An update the feed offers.
#[derive(Clone, Debug)]
pub struct Release {
    pub info: manifest::UpdateInfo,
    pub file: manifest::FileInfo,
    /// The file's resolved URL.
    pub url: String,
    pub file_name: String,
}

impl Release {
    pub fn version(&self) -> &str {
        &self.info.version
    }
}

/// The HTTP client for the feed and the downloads: no total timeout (a
/// download can take minutes), 30 s per read and connect.
pub fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("HydraNeo-Updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

/// The feed's newer release for this target, if any (stable only; the
/// app's check, with early access, is [`github::check`]).
pub fn check(
    client: &reqwest::blocking::Client,
    config: &Config,
    target: &Target,
    current_version: &str,
) -> Result<Option<Release>, String> {
    // fork: the file is picked by name from the one latest.yml
    Ok(github::check(client, config, target, current_version, false, &[])?.map(|(r, _)| r))
}

#[cfg(test)]
mod fork_feed_tests {
    use super::releases_feed;

    #[test]
    fn no_feed_unless_one_is_configured() {
        assert_eq!(releases_feed(None, ""), None);
        assert_eq!(releases_feed(Some("  "), ""), None);
    }

    #[test]
    fn the_build_feed_and_its_run_time_override() {
        let built = "https://example.test/feed.json";
        assert_eq!(releases_feed(None, built).as_deref(), Some(built));
        assert_eq!(
            releases_feed(Some("https://other.test/f"), built).as_deref(),
            Some("https://other.test/f")
        );
        assert_eq!(releases_feed(Some("off"), built), None);
    }
}
