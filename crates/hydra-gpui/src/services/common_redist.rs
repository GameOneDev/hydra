//! The common redistributables, Windows only: their installers are
//! downloaded into `<userData>/CommonRedist` at startup, and before a game
//! launches the preflight checks that the runtimes are on the system,
//! installing the missing ones with `install.bat` (once it passes, the
//! `commonRedistPassed` flag skips it). Each runtime is tried once
//! (`commonRedistAttempted`): one that can't be installed doesn't hold up
//! every launch, and the settings' Install button tries them all again. The
//! launch goes on whatever the preflight answers.
//!
//! `HYDRA_COMMON_REDIST_DRY_RUN=1` (and every test run, through
//! `HYDRA_LIBRARY_SYNC_DRY_RUN`) skips the downloads and never runs
//! `install.bat`; the preflight then only reads the system checks.
//! `HYDRA_COMMON_REDIST_SYSTEM_ROOT=<folder>` stands in for `%SystemRoot%`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hydra_db::{Db, keys};

/// The installer files (`install.bat` is the app's own, see [`SCRIPT`]).
const REDISTRIBUTABLES: [&str; 5] = [
    "dotNetFx40_Full_setup.exe",
    "directx_Jun2010_redist.exe",
    "oalinst.exe",
    "xnafx40_redist.msi",
    "VisualCppRedist_AIO_x86_x64.exe",
];
const DOWNLOAD_BASE: &str =
    "https://github.com/hydralauncher/hydra-common-redist/raw/refs/heads/main/";
/// How long install.bat gets.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const INSTALL_COMPLETE: &str = "Installation complete";
/// Written to the installers' folder before each run.
const SCRIPT: &str = include_str!("../../resources/common-redist-install.bat");
/// What install.bat can install, by the names it takes.
pub const COMPONENTS: [&str; 5] = ["dotnet", "directx", "openal", "vcredist", "xna"];

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

fn dry_run() -> bool {
    flag("HYDRA_COMMON_REDIST_DRY_RUN") || flag("HYDRA_LIBRARY_SYNC_DRY_RUN")
}

/// The installers' folder.
pub fn directory() -> Option<PathBuf> {
    hydra_db::paths::native_user_data().map(|d| d.join("CommonRedist"))
}

/// Every installer file is there.
pub fn can_install(dir: &Path) -> bool {
    REDISTRIBUTABLES.iter().all(|f| dir.join(f).exists())
}

fn system_root() -> PathBuf {
    std::env::var_os("HYDRA_COMMON_REDIST_SYSTEM_ROOT")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// The runtimes missing from the system (of [`COMPONENTS`]).
fn missing_system_redistributables(system_root: &Path) -> Vec<&'static str> {
    let system32 = system_root.join("System32");
    let net = system_root.join("Microsoft.NET");
    let checks: [(&str, bool); 5] = [
        (
            "vcredist",
            system32.join("vcruntime140.dll").exists() && system32.join("msvcp140.dll").exists(),
        ),
        ("directx", system32.join("d3dx9_43.dll").exists()),
        ("openal", system32.join("OpenAL32.dll").exists()),
        (
            "dotnet",
            net.join("Framework")
                .join("v4.0.30319")
                .join("clr.dll")
                .exists(),
        ),
        (
            "xna",
            net.join("assembly")
                .join("GAC_32")
                .join("Microsoft.Xna.Framework")
                .exists()
                || net
                    .join("assembly")
                    .join("GAC_MSIL")
                    .join("Microsoft.Xna.Framework")
                    .exists(),
        ),
    ];
    let mut missing = Vec::new();
    for (name, installed) in checks {
        log::info!(
            "System check: {name} - {}",
            if installed { "installed" } else { "MISSING" }
        );
        if !installed {
            missing.push(name);
        }
    }
    missing
}

/// The missing runtimes no install ran for yet.
fn to_install(missing: &[&'static str], attempted: &[String]) -> Vec<&'static str> {
    missing
        .iter()
        .copied()
        .filter(|name| !attempted.iter().any(|a| a == name))
        .collect()
}

/// Downloads every installer that isn't there.
fn download(dir: &Path) -> Result<(), String> {
    log::info!(
        "Starting download of redistributables to: {}",
        dir.display()
    );
    if dry_run() {
        eprintln!("[common-redist] dry run: skipped the installer downloads");
        return Err("dry run".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let http = reqwest::blocking::Client::builder()
        .user_agent(concat!("Hydra/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(10 * 60))
        .build()
        .map_err(|e| e.to_string())?;
    for redist in REDISTRIBUTABLES {
        let path = dir.join(redist);
        if path.exists() {
            log::info!("Skipping {redist} - already exists");
            continue;
        }
        log::info!("Downloading {redist}...");
        let bytes = http
            .get(format!("{DOWNLOAD_BASE}{redist}"))
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.bytes())
            .map_err(|e| format!("{redist}: {e}"))?;
        std::fs::write(&path, &bytes).map_err(|e| format!("{redist}: {e}"))?;
        log::info!("Downloaded {redist} successfully");
    }
    log::info!("All redistributables downloaded");
    Ok(())
}

/// The installers come down in the background at startup (Windows).
pub fn download_at_startup() {
    if !cfg!(windows) {
        return;
    }
    let Some(dir) = directory() else { return };
    std::thread::Builder::new()
        .name("common-redist".into())
        .spawn(move || {
            if let Err(error) = download(&dir) {
                log::error!("Failed to download the common redistributables: {error}");
            }
        })
        .ok();
}

/// Batch files need CRLF line ends (the repository keeps LF).
fn script() -> String {
    SCRIPT.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// The log's last complete line.
fn last_line(log: &str) -> &str {
    log.split('\n').rev().nth(1).unwrap_or_default().trim()
}

/// Run install.bat hidden for `components` and follow its log until
/// "Installation complete" (true), its end or the 5 minute timeout. Once it
/// started, the components are saved as attempted.
pub fn install(db: &Db, dir: &Path, components: &[&str], on_line: impl Fn(&str)) -> bool {
    if hydra_core::test_mode::block("common redistributables install") {
        return false;
    }
    if dry_run() {
        eprintln!("[common-redist] dry run: install.bat not run");
        return false;
    }
    // emptied, or the last run's "Installation complete" would end this one
    let log = dir.join("install.log");
    if let Err(error) =
        std::fs::write(dir.join("install.bat"), script()).and_then(|()| std::fs::write(&log, ""))
    {
        log::error!("Failed to write install.bat: {error}");
        return false;
    }
    let mut command = hydra_core::process::command("cmd");
    command
        .current_dir(dir)
        .args(["/C", r".\install.bat"])
        .args(components);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            log::error!("Failed to run install.bat: {error}");
            return false;
        }
    };
    let mut attempted = attempted(db);
    for name in components {
        if !attempted.iter().any(|a| a == name) {
            attempted.push(name.to_string());
        }
    }
    let _ = db.put(keys::COMMON_REDIST_ATTEMPTED, &attempted);
    let started = Instant::now();
    let mut last = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        // before the log is read, so its last lines count
        let ended = child.try_wait().ok().flatten();
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text != last {
            let line = last_line(&text);
            if !line.is_empty() {
                log::info!("[common-redist] {line}");
                on_line(line);
            }
            if line.contains(INSTALL_COMPLETE) {
                return true;
            }
            last = text;
        }
        if let Some(status) = ended {
            log::error!("install.bat ended before the installation completed: {status}");
            return false;
        }
        if started.elapsed() > INSTALL_TIMEOUT {
            log::error!("Common redistributables installation timed out");
            return false;
        }
    }
}

/// The runtimes an install already ran for.
fn attempted(db: &Db) -> Vec<String> {
    db.get(keys::COMMON_REDIST_ATTEMPTED).unwrap_or_default()
}

/// The game launcher window's status line.
fn progress(status: &'static str, detail: Option<String>) {
    crate::game_launcher::preflight_progress(status, detail);
}

/// The preflight (blocking): true when the runtimes are there (or were
/// installed now). The game launches either way.
pub fn run_preflight(db: &Db) -> bool {
    if !cfg!(windows) {
        return true;
    }
    log::info!("Running common redistributables preflight check");
    if db.get::<bool>(keys::COMMON_REDIST_PASSED) == Some(true) {
        log::info!("Preflight already passed, skipping checks");
        progress("complete", None);
        return true;
    }
    let Some(dir) = directory() else {
        return false;
    };
    progress("checking", None);
    let missing = missing_system_redistributables(&system_root());
    if missing.is_empty() {
        log::info!("All redistributables are installed on the system");
        let _ = db.put(keys::COMMON_REDIST_PASSED, &true);
        progress("complete", None);
        return true;
    }
    log::info!("Some redistributables are missing on the system: {missing:?}");
    let components = to_install(&missing, &attempted(db));
    if components.is_empty() {
        log::info!("An install already ran for them, not trying again");
        progress("complete", None);
        return false;
    }
    if !can_install(&dir) {
        log::info!("Installer files not downloaded, downloading now");
        progress("downloading", None);
        if let Err(error) = download(&dir) {
            log::error!("Failed to download installer files: {error}");
            progress("error", Some("download_failed".into()));
            return false;
        }
    }
    log::info!("Installing common redistributables: {components:?}");
    progress("installing", None);
    if !install(db, &dir, &components, |line| {
        progress("installing", Some(line.to_string()))
    }) {
        log::error!("Preflight installation did not complete successfully");
        progress("error", Some("install_failed".into()));
        return false;
    }
    progress("complete", None);
    let missing = missing_system_redistributables(&system_root());
    if !missing.is_empty() {
        log::error!("Still missing after the installation: {missing:?}");
        return false;
    }
    let _ = db.put(keys::COMMON_REDIST_PASSED, &true);
    log::info!("Preflight completed successfully");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_is_tried_once() {
        let missing = ["directx", "xna"];
        assert_eq!(to_install(&missing, &[]), missing);
        assert_eq!(to_install(&missing, &["xna".into()]), ["directx"]);
        // the install failed or didn't help: launches don't run it again
        let attempted = ["directx".to_string(), "xna".to_string()];
        assert!(to_install(&missing, &attempted).is_empty());
    }

    #[test]
    fn the_script_knows_every_component() {
        let script = script();
        assert!(!script.replace("\r\n", "").contains('\n'));
        for name in COMPONENTS {
            assert!(script.contains(&format!("\r\n:{name}\r\n")), "{name}");
        }
        for file in REDISTRIBUTABLES {
            assert!(script.contains(file), "{file}");
        }
        assert!(script.contains(INSTALL_COMPLETE));
    }

    #[test]
    fn missing_runtimes_are_components() {
        let missing = missing_system_redistributables(Path::new("/nonexistent"));
        assert_eq!(missing.len(), COMPONENTS.len());
        assert!(missing.iter().all(|name| COMPONENTS.contains(name)));
    }

    #[test]
    fn the_log_line_is_the_last_complete_one() {
        assert_eq!(last_line(""), "");
        assert_eq!(
            last_line("Installing OpenAL\r\nInstal"),
            "Installing OpenAL"
        );
        assert_eq!(
            last_line("a\r\nInstallation complete\r\n"),
            INSTALL_COMPLETE
        );
    }
}
