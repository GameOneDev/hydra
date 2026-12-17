//! Fork: the updater's feed is the fork's GitHub releases, read through one
//! electron-builder `latest.yml` per release that lists every platform's
//! package.
//!
//! - **Stable**: the release GitHub marks "Latest", through
//!   `<feed>/latest.yml` (`HYDRA_UPDATE_FEED_URL`, by default
//!   `https://github.com/GameOneDev/hydra/releases/latest/download`).
//! - **Beta** ("Get updates early"): also GitHub's pre-releases. The newest
//!   non-draft release by semver from the GitHub API; when it is newer than
//!   the stable one, its own `releases/download/<tag>/latest.yml`. Any
//!   failure there (rate limit, a release still uploading) falls back to
//!   stable.
//! - **This install's file**: picked by its name, loosely and
//!   case-insensitively, like the glob `*windows*arm64*.zip`: the platform
//!   (`windows`, `linux`, `macos` / `mac` / `darwin`; implied by `.AppImage`,
//!   `.deb`, `.rpm`, `.dmg`, `.exe`, `.msi`), the architecture (`arm64` /
//!   `aarch64`, else `x64` / `x86_64` / `amd64`) and the kind this install
//!   takes. Renaming the release files keeps working as long as the names
//!   keep those words. An ARM name never matches x64.
//! - **Verify**: the sha512 in `latest.yml` only (no signature: the fork
//!   doesn't sign its releases).
//!
//! The same `latest.yml` serves Electron Hydra (v4) on Windows x64: its
//! electron-updater takes the first `.exe` in `files` (the x64 setup) and
//! runs it.

use serde::Deserialize;

use crate::manifest::{self, FileInfo, UpdateInfo};
use crate::{Config, Release, Target};

/// The one update info file every release carries.
pub const INFO_FILE: &str = "latest.yml";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    Macos,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

impl Platform {
    pub fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else {
            Platform::Linux
        }
    }
}

impl Arch {
    pub fn current() -> Arch {
        if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else {
            Arch::X64
        }
    }
}

/// The file name of a `files[].url` (its last path segment, lowercased).
fn name_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .replace("%20", " ")
        .to_ascii_lowercase()
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("")
}

/// The platform a release file is for: the word in its name, else what its
/// extension implies. None when unknown or when the name names two.
pub fn platform_of(name: &str) -> Option<Platform> {
    let name = name.to_ascii_lowercase();
    let mut named = Vec::new();
    if name.contains("windows") {
        named.push(Platform::Windows);
    }
    if name.contains("linux") {
        named.push(Platform::Linux);
    }
    // `darwin` contains `win`: there is no bare `win` alias
    if name.contains("macos") || name.contains("mac") || name.contains("darwin") {
        named.push(Platform::Macos);
    }
    match named.as_slice() {
        [one] => Some(*one),
        [] => match extension(&name) {
            "appimage" | "deb" | "rpm" => Some(Platform::Linux),
            "dmg" | "pkg" => Some(Platform::Macos),
            "exe" | "msi" => Some(Platform::Windows),
            _ => None,
        },
        _ => None,
    }
}

/// The architecture a release file's name says, if it says one. ARM first,
/// so an ARM name is never taken for x64.
pub fn arch_of(name: &str) -> Option<Arch> {
    let name = name.to_ascii_lowercase();
    if name.contains("arm64") || name.contains("aarch64") {
        Some(Arch::Arm64)
    } else if name.contains("x64")
        || name.contains("x86_64")
        || name.contains("x86-64")
        || name.contains("amd64")
    {
        Some(Arch::X64)
    } else {
        None
    }
}

/// The kinds (extensions, lowercase) `target` installs or links to on
/// `platform`, in order of preference.
pub fn kinds(target: &Target, platform: Platform) -> &'static [&'static str] {
    match target {
        // the folder swap; never the setup .exe (that is Electron Hydra's)
        Target::Folder { .. } => &["zip"],
        Target::AppImage { .. } => &["appimage"],
        Target::Manual { .. } => match platform {
            Platform::Windows => &["zip", "exe"],
            Platform::Macos => &["dmg", "zip"],
            Platform::Linux => &["appimage", "deb", "rpm"],
        },
    }
}

/// This install's file among `files`: the first of the first kind that has
/// one, for `platform` and `arch`. A name without an architecture counts as
/// x64 (electron-builder's default names), after the ones that say x64.
pub fn select<'a>(
    files: &'a [FileInfo],
    platform: Platform,
    arch: Arch,
    kinds: &[&str],
) -> Option<&'a FileInfo> {
    for kind in kinds {
        let of_kind: Vec<(&FileInfo, Option<Arch>)> = files
            .iter()
            .map(|f| (f, name_of(&f.url)))
            .filter(|(_, name)| extension(name) == *kind && platform_of(name) == Some(platform))
            .map(|(f, name)| (f, arch_of(&name)))
            .collect();
        let exact = of_kind.iter().find(|(_, a)| *a == Some(arch));
        let unnamed = (arch == Arch::X64)
            .then(|| of_kind.iter().find(|(_, a)| a.is_none()))
            .flatten();
        if let Some((file, _)) = exact.or(unnamed) {
            return Some(file);
        }
    }
    None
}

/// `https://github.com/<owner>/<repo>/...` -> (owner, repo).
pub fn repository(feed: &str) -> Option<(String, String)> {
    let rest = feed
        .trim()
        .strip_prefix("https://github.com/")
        .or_else(|| feed.trim().strip_prefix("http://github.com/"))?;
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    Some((owner.to_string(), repo.to_string()))
}

/// One entry of `GET /repos/<owner>/<repo>/releases`.
#[derive(Clone, Debug, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub html_url: Option<String>,
}

/// The newest non-draft release in the API's list, by semver (its tag,
/// without a leading `v`).
pub fn newest<'a>(
    releases: impl IntoIterator<Item = &'a GithubRelease>,
) -> Option<&'a GithubRelease> {
    releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((manifest::version(&r.tag_name)?, r)))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

/// The pre-release to take instead of `stable` for early access: the newest
/// release this install didn't roll back from, when it is newer than both
/// `stable` and `current`.
pub fn beta_over<'a>(
    releases: &'a [GithubRelease],
    stable: Option<&str>,
    current: &str,
    refused: &[String],
) -> Option<&'a GithubRelease> {
    let best = newest(
        releases
            .iter()
            .filter(|r| !is_refused(refused, &r.tag_name)),
    )?;
    let newer_than_stable = stable.is_none_or(|s| manifest::is_newer(&best.tag_name, s));
    (newer_than_stable && manifest::is_newer(&best.tag_name, current)).then_some(best)
}

/// A file of the feed, read whole (`limit` bytes at most).
fn get(
    client: &reqwest::blocking::Client,
    url: &str,
    accept: Option<&str>,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut request = client.get(url).header("Cache-Control", "no-cache");
    if let Some(accept) = accept {
        request = request
            .header("Accept", accept)
            .header("X-GitHub-Api-Version", "2022-11-28");
    }
    let response = request.send().map_err(|e| format!("{url}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("{url}: HTTP {}", response.status().as_u16()));
    }
    let bytes = response.bytes().map_err(|e| format!("{url}: {e}"))?;
    if bytes.len() > limit {
        return Err(format!("{url}: {} bytes is too large", bytes.len()));
    }
    Ok(bytes.to_vec())
}

/// `<base>/latest.yml`.
fn info(client: &reqwest::blocking::Client, base: &str) -> Result<UpdateInfo, String> {
    let url = manifest::resolve(base, INFO_FILE);
    let bytes = get(client, &url, None, 1 << 20)?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{url}: not UTF-8"))?;
    manifest::parse(&text)
}

/// The pre-releases the GitHub API lists for the feed's repository.
fn list_releases(
    client: &reqwest::blocking::Client,
    owner: &str,
    repo: &str,
) -> Result<Vec<GithubRelease>, String> {
    let url = format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=30");
    let bytes = get(client, &url, Some("application/vnd.github+json"), 16 << 20)?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{url}: {e}"))
}

/// `info`'s file for this install, as the download takes it.
fn release(info: UpdateInfo, base: &str, target: &Target) -> Result<Release, String> {
    let (platform, arch) = (Platform::current(), Arch::current());
    let files = info.file_list();
    let file = select(&files, platform, arch, kinds(target, platform))
        .cloned()
        .ok_or_else(|| {
            format!(
                "no {platform:?}-{arch:?} release file in {} ({})",
                info.version,
                kinds(target, platform).join(", ")
            )
        })?;
    let ext = extension(&name_of(&file.url)).to_string();
    let ext = if ext == "appimage" {
        "AppImage".into()
    } else {
        ext
    };
    Ok(Release {
        url: manifest::resolve(base, &file.url),
        file_name: manifest::safe_file_name(&file.url, &ext),
        file,
        info,
    })
}

fn is_refused(refused: &[String], version: &str) -> bool {
    refused.iter().any(|v| {
        manifest::version(v).is_some() && manifest::version(v) == manifest::version(version)
    })
}

/// The newer release this install should take, with the page the manual
/// card opens: the stable one, or for `early_access` a newer pre-release.
/// Versions in `refused` (rolled back on this install) are never offered.
pub fn check(
    client: &reqwest::blocking::Client,
    config: &Config,
    target: &Target,
    current: &str,
    early_access: bool,
    refused: &[String],
) -> Result<Option<(Release, Option<String>)>, String> {
    let feed = config
        .feed_url
        .as_deref()
        .ok_or_else(|| "no update feed configured".to_string())?;
    let stable = info(client, feed);
    if let Err(e) = &stable {
        log::warn!("Auto-update: {e}");
    }
    let stable = stable.ok();
    let repo = repository(feed);
    if early_access && let Some((owner, name)) = &repo {
        match find_beta(
            client,
            owner,
            name,
            stable.as_ref(),
            current,
            refused,
            target,
        ) {
            Ok(Some(found)) => return Ok(Some(found)),
            Ok(None) => {}
            Err(e) => log::warn!("Auto-update: no pre-release ({e}), checking stable"),
        }
    }
    let Some(stable) = stable else {
        return Err("couldn't read the stable release's update info".into());
    };
    if !manifest::is_newer(&stable.version, current) {
        log::info!(
            "Update for version {current} is not available (latest version: {})",
            stable.version
        );
        return Ok(None);
    }
    if is_refused(refused, &stable.version) {
        log::info!(
            "Version {} is not offered: rolled back on this install",
            stable.version
        );
        return Ok(None);
    }
    Ok(Some((
        release(stable, feed, target)?,
        config.releases_page(),
    )))
}

fn find_beta(
    client: &reqwest::blocking::Client,
    owner: &str,
    repo: &str,
    stable: Option<&UpdateInfo>,
    current: &str,
    refused: &[String],
    target: &Target,
) -> Result<Option<(Release, Option<String>)>, String> {
    let releases = list_releases(client, owner, repo)?;
    let Some(beta) = beta_over(
        &releases,
        stable.map(|s| s.version.as_str()),
        current,
        refused,
    ) else {
        return Ok(None);
    };
    let base = format!(
        "https://github.com/{owner}/{repo}/releases/download/{}",
        beta.tag_name
    );
    let info = info(client, &base)?;
    // the tag and its latest.yml disagree: trust neither over stable
    if manifest::version(&info.version) != manifest::version(&beta.tag_name) {
        return Err(format!(
            "{} carries latest.yml for {}",
            beta.tag_name, info.version
        ));
    }
    let page = beta.html_url.clone().or_else(|| {
        Some(format!(
            "https://github.com/{owner}/{repo}/releases/tag/{}",
            beta.tag_name
        ))
    });
    log::info!("Auto-update: early access, pre-release {}", beta.tag_name);
    Ok(Some((release(info, &base, target)?, page)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one latest.yml a release carries: every platform's package, the
    /// Windows x64 setup first (Electron Hydra's updater takes the first
    /// .exe), and the legacy top-level fields pointing at it.
    const MERGED: &str = r#"version: 5.0.3
files:
  - url: Hydra-5.0.3-windows-x64-setup.exe
    sha512: c2V0dXAteDY0
    size: 101
  - url: Hydra-5.0.3-windows-x64-portable.zip
    sha512: emlwLXg2NA==
    size: 102
  - url: Hydra-5.0.3-windows-arm64-setup.exe
    sha512: c2V0dXAtYXJt
    size: 103
  - url: Hydra-5.0.3-windows-arm64-portable.zip
    sha512: emlwLWFybQ==
    size: 104
  - url: Hydra-5.0.3-linux-x86_64.AppImage
    sha512: YXBwaW1hZ2UteDY0
    size: 105
  - url: Hydra-5.0.3-linux-amd64.deb
    sha512: ZGViLXg2NA==
    size: 106
  - url: Hydra-5.0.3-linux-x86_64.rpm
    sha512: cnBtLXg2NA==
    size: 111
  - url: Hydra-5.0.3-linux-aarch64.AppImage
    sha512: YXBwaW1hZ2UtYXJt
    size: 107
  - url: Hydra-5.0.3-linux-arm64.deb
    sha512: ZGViLWFybQ==
    size: 108
  - url: Hydra-5.0.3-macos-arm64.zip
    sha512: bWFjLWFybQ==
    size: 109
  - url: Hydra-5.0.3-macos-x64.zip
    sha512: bWFjLXg2NA==
    size: 110
path: Hydra-5.0.3-windows-x64-setup.exe
sha512: c2V0dXAteDY0
releaseDate: '2026-12-16T00:00:00.000Z'
"#;

    fn files() -> Vec<FileInfo> {
        manifest::parse(MERGED).unwrap().file_list()
    }

    fn folder() -> Target {
        Target::Folder {
            dir: "C:/Hydra".into(),
            exe_name: "hydra.exe".into(),
        }
    }

    fn appimage() -> Target {
        Target::AppImage {
            path: "/opt/Hydra.AppImage".into(),
        }
    }

    fn manual() -> Target {
        Target::Manual {
            reason: "test".into(),
        }
    }

    fn pick(platform: Platform, arch: Arch, target: &Target) -> Option<String> {
        let files = files();
        select(&files, platform, arch, kinds(target, platform)).map(|f| f.url.clone())
    }

    #[test]
    fn every_install_gets_its_own_package() {
        use Arch::*;
        use Platform::*;
        let cases = [
            (
                Windows,
                X64,
                folder(),
                "Hydra-5.0.3-windows-x64-portable.zip",
            ),
            (
                Windows,
                Arm64,
                folder(),
                "Hydra-5.0.3-windows-arm64-portable.zip",
            ),
            (
                Windows,
                X64,
                manual(),
                "Hydra-5.0.3-windows-x64-portable.zip",
            ),
            (
                Windows,
                Arm64,
                manual(),
                "Hydra-5.0.3-windows-arm64-portable.zip",
            ),
            (Linux, X64, appimage(), "Hydra-5.0.3-linux-x86_64.AppImage"),
            (
                Linux,
                Arm64,
                appimage(),
                "Hydra-5.0.3-linux-aarch64.AppImage",
            ),
            (Linux, X64, manual(), "Hydra-5.0.3-linux-x86_64.AppImage"),
            (Linux, Arm64, manual(), "Hydra-5.0.3-linux-aarch64.AppImage"),
            (Macos, X64, manual(), "Hydra-5.0.3-macos-x64.zip"),
            (Macos, Arm64, manual(), "Hydra-5.0.3-macos-arm64.zip"),
        ];
        for (platform, arch, target, expected) in cases {
            assert_eq!(
                pick(platform, arch, &target).as_deref(),
                Some(expected),
                "{platform:?} {arch:?} {target:?}"
            );
        }
    }

    #[test]
    fn the_deb_when_there_is_no_appimage() {
        let files: Vec<FileInfo> = files()
            .into_iter()
            .filter(|f| !f.url.ends_with(".AppImage"))
            .collect();
        let kinds = kinds(&manual(), Platform::Linux);
        let x64 = select(&files, Platform::Linux, Arch::X64, kinds).unwrap();
        assert_eq!(x64.url, "Hydra-5.0.3-linux-amd64.deb");
        let arm = select(&files, Platform::Linux, Arch::Arm64, kinds).unwrap();
        assert_eq!(arm.url, "Hydra-5.0.3-linux-arm64.deb");
        // an AppImage install never takes a .deb
        let kinds = super::kinds(&appimage(), Platform::Linux);
        assert!(select(&files, Platform::Linux, Arch::X64, kinds).is_none());
    }

    #[test]
    fn the_rpm_when_there_is_no_appimage_or_deb() {
        let files: Vec<FileInfo> = files()
            .into_iter()
            .filter(|f| !f.url.ends_with(".AppImage") && !f.url.ends_with(".deb"))
            .collect();
        let kinds = kinds(&manual(), Platform::Linux);
        let x64 = select(&files, Platform::Linux, Arch::X64, kinds).unwrap();
        assert_eq!(x64.url, "Hydra-5.0.3-linux-x86_64.rpm");
        // no arm64 rpm: never the x64 one
        assert!(select(&files, Platform::Linux, Arch::Arm64, kinds).is_none());
    }

    #[test]
    fn a_windows_folder_install_never_takes_the_setup() {
        let files: Vec<FileInfo> = files()
            .into_iter()
            .filter(|f| !f.url.ends_with(".zip"))
            .collect();
        let kinds = kinds(&folder(), Platform::Windows);
        assert!(select(&files, Platform::Windows, Arch::X64, kinds).is_none());
        assert!(select(&files, Platform::Windows, Arch::Arm64, kinds).is_none());
    }

    /// electron-updater 6's `findFile(files, "exe")`: the first file whose
    /// name ends in `.exe`, which Electron Hydra on Windows x64 installs.
    #[test]
    fn electron_hydra_takes_the_windows_x64_setup() {
        let info = manifest::parse(MERGED).unwrap();
        let first_exe = info
            .files
            .iter()
            .find(|f| f.url.to_lowercase().ends_with(".exe"))
            .unwrap();
        assert_eq!(first_exe.url, "Hydra-5.0.3-windows-x64-setup.exe");
        assert_eq!(info.path.as_deref(), Some(first_exe.url.as_str()));
        assert_eq!(info.sha512.as_deref(), Some(first_exe.sha512.as_str()));
    }

    #[test]
    fn arm64_never_matches_x64() {
        for name in [
            "Hydra-5.0.3-windows-arm64-portable.zip",
            "hydra_ARM64_Windows_6.0.zip",
            "Hydra-x64ish-aarch64-linux.AppImage",
            "Hydra-5.0.3-linux-arm64.deb",
        ] {
            assert_eq!(arch_of(name), Some(Arch::Arm64), "{name}");
        }
        let arm_only: Vec<FileInfo> = files()
            .into_iter()
            .filter(|f| arch_of(&f.url) == Some(Arch::Arm64))
            .collect();
        for platform in [Platform::Windows, Platform::Linux, Platform::Macos] {
            for target in [folder(), appimage(), manual()] {
                let kinds = kinds(&target, platform);
                assert!(select(&arm_only, platform, Arch::X64, kinds).is_none());
            }
        }
    }

    #[test]
    fn architecture_and_platform_aliases() {
        assert_eq!(arch_of("a-x86_64.AppImage"), Some(Arch::X64));
        assert_eq!(arch_of("a-x86-64.AppImage"), Some(Arch::X64));
        assert_eq!(arch_of("a-amd64.deb"), Some(Arch::X64));
        assert_eq!(arch_of("a-X64.zip"), Some(Arch::X64));
        assert_eq!(arch_of("a-aarch64.AppImage"), Some(Arch::Arm64));
        assert_eq!(arch_of("Hydra-5.0.3.AppImage"), None);
        assert_eq!(platform_of("a-darwin-arm64.zip"), Some(Platform::Macos));
        assert_eq!(platform_of("a-mac-arm64.zip"), Some(Platform::Macos));
        assert_eq!(platform_of("a-MacOS-x64.zip"), Some(Platform::Macos));
        assert_eq!(platform_of("a-Windows-x64.zip"), Some(Platform::Windows));
        // implied by the extension
        assert_eq!(platform_of("Hydra-5.0.3.AppImage"), Some(Platform::Linux));
        assert_eq!(platform_of("hydra_5.0.3_amd64.deb"), Some(Platform::Linux));
        assert_eq!(
            platform_of("Hydra Setup 5.0.3.exe"),
            Some(Platform::Windows)
        );
        // a zip has to say
        assert_eq!(platform_of("Hydra-5.0.3-x64.zip"), None);
        // two platforms: neither
        assert_eq!(platform_of("hydra-linux-windows.zip"), None);
    }

    #[test]
    fn renamed_and_reordered_files_still_match() {
        let files = vec![
            FileInfo {
                url: "hydra_ARM64_Windows_6.0.zip".into(),
                sha512: "a".into(),
                size: None,
            },
            FileInfo {
                url: "HYDRA.6.0.MACOS.X64.ZIP".into(),
                sha512: "b".into(),
                size: None,
            },
            FileInfo {
                url: "https://cdn.example/dl/hydra_6.0_windows_amd64.zip?x=1".into(),
                sha512: "c".into(),
                size: None,
            },
            FileInfo {
                url: "Hydra-6.0.AppImage".into(),
                sha512: "d".into(),
                size: None,
            },
        ];
        let kinds = kinds(&folder(), Platform::Windows);
        assert_eq!(
            select(&files, Platform::Windows, Arch::Arm64, kinds)
                .unwrap()
                .sha512,
            "a"
        );
        assert_eq!(
            select(&files, Platform::Windows, Arch::X64, kinds)
                .unwrap()
                .sha512,
            "c"
        );
        let mac = super::kinds(&manual(), Platform::Macos);
        assert_eq!(
            select(&files, Platform::Macos, Arch::X64, mac)
                .unwrap()
                .sha512,
            "b"
        );
        assert!(select(&files, Platform::Macos, Arch::Arm64, mac).is_none());
        // a name without an architecture is x64's, never ARM's
        let linux = super::kinds(&appimage(), Platform::Linux);
        assert_eq!(
            select(&files, Platform::Linux, Arch::X64, linux)
                .unwrap()
                .sha512,
            "d"
        );
        assert!(select(&files, Platform::Linux, Arch::Arm64, linux).is_none());
    }

    #[test]
    fn the_explicit_x64_name_before_one_without_an_architecture() {
        let files = vec![
            FileInfo {
                url: "Hydra-6.0.AppImage".into(),
                sha512: "plain".into(),
                size: None,
            },
            FileInfo {
                url: "Hydra-6.0-linux-x86_64.AppImage".into(),
                sha512: "x64".into(),
                size: None,
            },
        ];
        let kinds = kinds(&appimage(), Platform::Linux);
        assert_eq!(
            select(&files, Platform::Linux, Arch::X64, kinds)
                .unwrap()
                .sha512,
            "x64"
        );
    }

    fn gh(tag: &str, prerelease: bool, draft: bool) -> GithubRelease {
        GithubRelease {
            tag_name: tag.into(),
            draft,
            prerelease,
            html_url: None,
        }
    }

    #[test]
    fn the_newest_pre_release_by_semver() {
        // the API's order isn't semver's
        let releases = [
            gh("v5.0.3-beta.2", true, false),
            gh("v5.0.3-beta.10", true, false),
            gh("v5.0.4-beta.1", true, true),
            gh("v5.0.2", false, false),
            gh("not-a-version", true, false),
        ];
        let beta = beta_over(&releases, Some("5.0.2"), "5.0.2", &[]).unwrap();
        assert_eq!(beta.tag_name, "v5.0.3-beta.10");
        // a draft is never taken
        assert_eq!(newest(&releases).unwrap().tag_name, "v5.0.3-beta.10");
    }

    #[test]
    fn stable_when_it_is_newer_than_every_pre_release() {
        let releases = [gh("v5.0.3-beta.1", true, false), gh("v5.0.3", false, false)];
        assert!(beta_over(&releases, Some("5.0.3"), "5.0.2", &[]).is_none());
        let releases = [gh("v5.0.3-beta.1", true, false)];
        assert!(beta_over(&releases, Some("5.0.3"), "5.0.2", &[]).is_none());
        // the same version as stable: stable's own path
        let releases = [gh("v5.0.3", false, false)];
        assert!(beta_over(&releases, Some("5.0.3"), "5.0.2", &[]).is_none());
    }

    #[test]
    fn no_downgrade_and_no_rolled_back_pre_release() {
        let releases = [gh("v5.0.3-beta.1", true, false)];
        // already on it, or on something newer
        assert!(beta_over(&releases, Some("5.0.2"), "5.0.3-beta.1", &[]).is_none());
        assert!(beta_over(&releases, Some("5.0.2"), "5.0.3", &[]).is_none());
        // stable unreadable: the pre-release still counts against current
        assert_eq!(
            beta_over(&releases, None, "5.0.2", &[]).unwrap().tag_name,
            "v5.0.3-beta.1"
        );
        // rolled back: the next older pre-release, not a block on stable
        let releases = [
            gh("v5.0.3-beta.2", true, false),
            gh("v5.0.3-beta.1", true, false),
        ];
        let refused = ["5.0.3-beta.2".to_string()];
        assert_eq!(
            beta_over(&releases, Some("5.0.2"), "5.0.2", &refused)
                .unwrap()
                .tag_name,
            "v5.0.3-beta.1"
        );
    }

    #[test]
    fn the_repository_behind_a_github_feed() {
        assert_eq!(
            repository("https://github.com/GameOneDev/hydra/releases/latest/download"),
            Some(("GameOneDev".into(), "hydra".into()))
        );
        assert_eq!(repository("https://example.test/feed"), None);
    }

    #[test]
    fn the_api_list_parses() {
        let json = r#"[{"tag_name":"v5.0.3-beta.1","draft":false,"prerelease":true,
            "html_url":"https://github.com/o/r/releases/tag/v5.0.3-beta.1","assets":[]}]"#;
        let releases: Vec<GithubRelease> = serde_json::from_str(json).unwrap();
        assert_eq!(releases[0].tag_name, "v5.0.3-beta.1");
        assert!(releases[0].prerelease);
    }
}
