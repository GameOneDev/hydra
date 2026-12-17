//! Fork: Steam games launched through Steam, and the one-click Steam import.
//!
//! v4 kept a Steam game installed by the Steam client as
//! `launchThroughSteam: true` with no executable, and opened
//! `steam://rungameid/<id>` to play it. v5 instead links the game's
//! executable and launches it through Steam itself when that executable
//! lies in its Steam install (`hydra_launch::steam_protocol`). So:
//!
//! - [`link_launch_through_steam`] gives a v4 game its executable, found
//!   from Steam's app info, else from Hydra's executable catalogue; v5's own
//!   launch takes over from there.
//! - A game neither can name keeps v4's model ([`launches_through_steam`]):
//!   it counts as installed and playable, and plays through
//!   [`launch_url`]. On macOS that is most games (their launch entry names
//!   an `.app` bundle).
//! - [`import_installed`] adds every game the Steam client has installed,
//!   or links it when the library has it, marking each with
//!   `launchThroughSteam` (the localconfig playtime and the session policy
//!   read the marker: `steam_local_playtime`).
//!
//! Everything here blocks (disk, the catalogue, the API): worker threads.
//! The follow-ups (achievements, cloud saves, the library refresh) belong to
//! the caller, which gets the [`scan::FoundGame`]s.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use hydra_db::{Db, keys};
use serde_json::{Map, Value, json};

use crate::api::HydraApi;
use crate::executables::{self, Scope};
use crate::scan::FoundGame;
use crate::steam_link::SteamPaths;
use crate::{library_actions, scan, steam_apps};

type Obj = Map<String, Value>;

/// The record field v4 set on games the Steam client manages.
pub const MARKER: &str = "launchThroughSteam";

fn text<'a>(game: &'a Obj, key: &str) -> Option<&'a str> {
    game.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn flag(game: &Obj, key: &str) -> bool {
    game.get(key).and_then(Value::as_bool) == Some(true)
}

/// A Steam game the Steam client manages (v4's marker), not deleted.
pub fn is_marked(game: &Obj) -> bool {
    text(game, "shop") == Some("steam") && flag(game, MARKER) && !flag(game, "isDeleted")
}

/// A marked game without an executable: it plays through Steam's URL
/// ([`launch_url`]) and counts as installed and playable.
pub fn launches_through_steam(game: &Obj) -> bool {
    is_marked(game)
        && text(game, "executablePath").is_none()
        && text(game, "objectId").is_some_and(steam_apps::is_valid_app_id)
}

/// For the library row of `game`: whether its marker goes, so the row
/// reads as upstream's would. It goes when the stored executable was found
/// gone (Steam uninstalled or moved the game, and the stale path would fail
/// the launch), and when a game without one isn't installed in any Steam
/// library while every library is there (`steam://` would only offer
/// Steam's install dialog).
/// `libraries` is the row builder's lazily detected list.
pub fn row_loses_marker(
    game: &Obj,
    executable_gone: bool,
    libraries: &mut Option<Vec<PathBuf>>,
) -> bool {
    if !is_marked(game) {
        return false;
    }
    if executable_gone {
        return true;
    }
    if text(game, "executablePath").is_some() {
        return false;
    }
    let libraries = libraries.get_or_insert_with(|| {
        steam_apps::steam_location()
            .map(|steam| steam_apps::library_folders(&steam))
            .unwrap_or_default()
    });
    // any state: a game Steam is updating (StateFlags without the fully
    // installed bit) still plays through Steam
    let installed = text(game, "objectId").is_some_and(|id| {
        steam_apps::app_install_directories(&HashSet::from([id.to_string()]), libraries)
            .contains_key(id)
    });
    if installed {
        return false;
    }
    // no Steam here (its own folder is missing): nothing plays it
    let has = |library: &PathBuf| library.join("steamapps").is_dir();
    if !libraries.first().is_some_and(has) {
        return true;
    }
    // another library that isn't there now (a drive not mounted) may hold
    // it: as upstream keeps a game on offline storage installed, keep it
    libraries.iter().skip(1).all(has)
}

/// Hydra counted the game's sessions (its playtime): Steam's own total
/// (the marker's localconfig playtime) would count them again.
fn hydra_counted(game: &Obj) -> bool {
    game.get("playTimeInMilliseconds")
        .and_then(Value::as_f64)
        .is_some_and(|t| t > 0.0)
}

/// A marked game whose stored executable is gone from a Steam library that
/// is there (Steam moved or reinstalled it): its path is stale.
fn stale_executable(game: &Obj, libraries: &[PathBuf]) -> bool {
    is_marked(game)
        && text(game, "executablePath").is_some_and(|path| scan::executable_gone(path, libraries))
}

/// Forgets a stale executable, so the game is linked again (or plays
/// through Steam's URL).
fn clear_executable(db: &Db, key: &str) {
    let _ = library_actions::update_game_record(db, key, |game| {
        game.remove("executablePath");
        game.remove("executablePathUpdatedAt");
    });
}

/// The URL that plays a [`launches_through_steam`] game.
pub fn launch_url(game: &Obj) -> Option<String> {
    launches_through_steam(game)
        .then(|| text(game, "objectId"))
        .flatten()
        .map(|id| format!("steam://rungameid/{id}"))
}

/// v4's filter for Steam tools that aren't games (used when Steam's app
/// info can't say).
pub fn is_known_tool(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    name.contains("steamworks common redistributables")
        || name == "proton"
        || name.starts_with("proton ")
        || name.contains("steam linux runtime")
}

/// Finds a Steam app's executable in its install folder.
pub trait Resolve {
    fn executable(&self, app_id: &str, install_directory: &Path) -> Option<PathBuf>;
    /// Steam's app kind ("game", "tool"...), when its app info has one.
    fn kind(&self, app_id: &str) -> Option<String>;
}

/// Steam's app info for the apps asked for, then Hydra's catalogue.
pub struct SteamResolver {
    infos: HashMap<String, steam_apps::AppInfo>,
}

impl SteamResolver {
    /// Reads `appinfo.vdf` once for `app_ids`.
    pub fn new(paths: &SteamPaths, app_ids: HashSet<String>) -> Self {
        let infos = paths
            .steam
            .as_ref()
            .filter(|_| !app_ids.is_empty())
            .map(|steam| {
                let path = steam.join("appcache").join("appinfo.vdf");
                steam_apps::read_app_info(&path, &app_ids).unwrap_or_else(|error| {
                    log::warn!(
                        target: "steam-import",
                        "Failed to read Steam app info from {} {error}",
                        path.display()
                    );
                    HashMap::new()
                })
            })
            .unwrap_or_default();
        Self { infos }
    }
}

impl Resolve for SteamResolver {
    fn executable(&self, app_id: &str, install_directory: &Path) -> Option<PathBuf> {
        if let Some(found) = self
            .infos
            .get(app_id)
            .and_then(|info| steam_apps::resolve_executable(info, install_directory))
        {
            return Some(found);
        }
        let known = executables::for_game("steam", app_id)?;
        executables::find_in_folder(install_directory, &known, Scope::Installation, None)
    }

    fn kind(&self, app_id: &str) -> Option<String> {
        self.infos.get(app_id).and_then(|info| info.kind.clone())
    }
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn found(game: &Obj, object_id: &str, executable: &str) -> FoundGame {
    FoundGame {
        title: text(game, "title").unwrap_or_default().to_string(),
        executable_path: executable.to_string(),
        icon_url: text(game, "iconUrl").map(str::to_string),
        shop: "steam".into(),
        object_id: object_id.to_string(),
    }
}

/// Marks the record (when `mark`) and sets `executable` unless it has one
/// (a user's choice is never overwritten). Some(the record) when it
/// changed.
fn mark_and_link(db: &Db, key: &str, executable: Option<&str>, mark: bool) -> Option<Obj> {
    let mut changed = false;
    let record = library_actions::update_game_record(db, key, |game| {
        if mark && !flag(game, MARKER) {
            game.insert(MARKER.into(), json!(true));
            changed = true;
        }
        if let Some(executable) = executable
            && text(game, "executablePath").is_none()
        {
            game.insert("executablePath".into(), json!(executable));
            game.insert("executablePathUpdatedAt".into(), json!(now_iso()));
            changed = true;
        }
    })
    .ok()
    .flatten()?;
    changed.then_some(record)
}

/// What [`link_launch_through_steam`] did.
#[derive(Debug, Default)]
pub struct Linked {
    /// The games that got an executable.
    pub linked: Vec<FoundGame>,
    /// Marked games still without one (they play through [`launch_url`]).
    pub unresolved: usize,
}

/// Gives each v4 `launchThroughSteam` game without an executable the one
/// its Steam install has. Games with an active Steam import are
/// `steam_link`'s.
pub fn link_launch_through_steam(db: &Db, libraries: &[PathBuf], resolve: &dyn Resolve) -> Linked {
    let mut result = Linked::default();
    let candidates: Vec<(String, Obj)> = db
        .entries::<Obj>(keys::GAMES)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, game)| {
            (launches_through_steam(game) || stale_executable(game, libraries))
                && !flag(game, "hasActiveSteamImport")
        })
        .collect();
    for (key, game) in candidates {
        if text(&game, "executablePath").is_some() {
            clear_executable(db, &key);
        }
        let object_id = text(&game, "objectId").unwrap_or_default().to_string();
        let executable = steam_apps::find_installed_app(&object_id, libraries)
            .and_then(|app| resolve.executable(&object_id, &app.install_directory));
        let Some(executable) = executable else {
            result.unresolved += 1;
            continue;
        };
        let executable = executable.to_string_lossy().into_owned();
        if mark_and_link(db, &key, Some(&executable), true).is_some() {
            log::info!(target: "steam-import", "Linked {object_id} (launchThroughSteam): {executable}");
            result.linked.push(found(&game, &object_id, &executable));
        }
    }
    if result.unresolved > 0 {
        log::info!(
            target: "steam-import",
            "{} launchThroughSteam games keep playing through steam://",
            result.unresolved
        );
    }
    result
}

/// What [`import_installed`] did.
#[derive(Debug, Default)]
pub struct Imported {
    /// Games added to the library (or restored from deleted).
    pub added: Vec<FoundGame>,
    /// Library games that got an executable or the marker.
    pub linked: Vec<FoundGame>,
    /// Games the Steam client has installed (tools left out).
    pub total: usize,
    /// Games that couldn't be added (their assets failed).
    pub failed: usize,
}

/// Adds or links every game the Steam client has fully installed (v4's
/// importSteamGames). A game no executable is found for is kept with the
/// marker alone, and plays through Steam's URL.
pub fn import_installed(
    db: &Db,
    api: &HydraApi,
    libraries: &[PathBuf],
    resolve: &dyn Resolve,
) -> Imported {
    let mut result = Imported::default();
    let apps: Vec<steam_apps::InstalledApp> = steam_apps::installed_apps(libraries)
        .into_iter()
        .filter(|app| match resolve.kind(&app.app_id) {
            Some(kind) => kind.eq_ignore_ascii_case("game"),
            None => !app.name.as_deref().is_some_and(is_known_tool),
        })
        .collect();
    result.total = apps.len();
    for app in apps {
        let object_id = app.app_id.as_str();
        let key = keys::game("steam", object_id);
        let executable = resolve
            .executable(object_id, &app.install_directory)
            .map(|p| p.to_string_lossy().into_owned());
        let existing: Option<Obj> = db.get_in(keys::GAMES, &key);
        match existing {
            Some(game) if !flag(&game, "isDeleted") => {
                // a game the user linked already is left as it is, and one
                // with an active Steam import is `steam_link`'s
                if flag(&game, "hasActiveSteamImport") {
                    continue;
                }
                if text(&game, "executablePath").is_some() {
                    if !stale_executable(&game, libraries) {
                        continue;
                    }
                    clear_executable(db, &key);
                }
                // Hydra counted this game's sessions: Steam's own total
                // (the marker's playtime) would count them again, so with
                // an executable it stays upstream's (Hydra counts, v5
                // launches it through Steam). Without one it needs the
                // marker to play.
                let mark = executable.is_none() || !hydra_counted(&game);
                if let Some(record) = mark_and_link(db, &key, executable.as_deref(), mark) {
                    let path = text(&record, "executablePath").unwrap_or_default();
                    result.linked.push(found(&record, object_id, path));
                }
            }
            _ => {
                // new, or deleted: as the scan adds a game (its kept title,
                // remote id and playtime included)
                let Some(added) = scan::add_outside_library(
                    db,
                    api,
                    object_id,
                    executable.as_deref().unwrap_or(""),
                ) else {
                    result.failed += 1;
                    continue;
                };
                let _ = library_actions::update_game_record(db, &key, |game| {
                    // a restored game keeps its playtime: the same rule as
                    // a library game's
                    if executable.is_none() || !hydra_counted(game) {
                        game.insert(MARKER.into(), json!(true));
                    }
                    if executable.is_none() {
                        game.remove("executablePath");
                        game.remove("executablePathUpdatedAt");
                    }
                });
                result.added.push(added);
            }
        }
    }
    log::info!(
        target: "steam-import",
        "Steam import: {} added, {} linked, {} failed, of {} installed",
        result.added.len(),
        result.linked.len(),
        result.failed,
        result.total
    );
    result
}

/// [`import_installed`] then [`link_launch_through_steam`], with Steam's
/// own folders and app info.
pub fn import_detected(db: &Db, api: &HydraApi) -> Imported {
    let paths = SteamPaths::detect();
    let apps = steam_apps::installed_apps(&paths.libraries);
    let ids: HashSet<String> = apps.iter().map(|app| app.app_id.clone()).collect();
    // the catalogue fallback reads the executables store: signed in, the
    // library sync fills it (wait, as the watcher does), then ask only for
    // the games this import may link (not in the library, deleted, or
    // without an executable), tools left out
    while executables::is_waiting_for_library(api) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let wanted: Vec<&str> = apps
        .iter()
        .filter(|app| !app.name.as_deref().is_some_and(is_known_tool))
        .filter(|app| {
            let record: Option<Obj> = db.get_in(keys::GAMES, &keys::game("steam", &app.app_id));
            record.is_none_or(|game| {
                flag(&game, "isDeleted") || text(&game, "executablePath").is_none()
            })
        })
        .map(|app| app.app_id.as_str())
        .collect();
    executables::ensure_games(api, wanted, false);
    let resolver = SteamResolver::new(&paths, ids);
    let mut imported = import_installed(db, api, &paths.libraries, &resolver);
    let linked = link_launch_through_steam(db, &paths.libraries, &resolver);
    imported.linked.extend(linked.linked);
    imported
}

/// [`link_launch_through_steam`] with Steam's own folders and app info
/// (the startup pass).
pub fn link_detected(db: &Db, api: &HydraApi) -> Linked {
    let paths = SteamPaths::detect();
    let ids: HashSet<String> = db
        .entries::<Obj>(keys::GAMES)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, game)| launches_through_steam(game))
        .filter_map(|(_, game)| text(&game, "objectId").map(str::to_string))
        .collect();
    if ids.is_empty() || paths.libraries.is_empty() {
        return Linked::default();
    }
    let resolver = SteamResolver::new(&paths, ids.clone());
    let mut linked = link_launch_through_steam(db, &paths.libraries, &resolver);
    if linked.unresolved == 0 {
        return linked;
    }
    // the catalogue fallback reads the executables store: signed in, the
    // library sync fills it (wait for it, as the watcher does, bounded by
    // the store's own wait), then ask for what it lacks, and try again
    while executables::is_waiting_for_library(api) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    executables::ensure_games(api, ids.iter().map(String::as_str), false);
    let again = link_launch_through_steam(db, &paths.libraries, &resolver);
    linked.linked.extend(again.linked);
    linked.unresolved = again.unresolved;
    linked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resolves `<install>/game.exe` when it exists; kinds by id.
    struct Fixture {
        kinds: HashMap<String, String>,
    }

    impl Resolve for Fixture {
        fn executable(&self, _: &str, install_directory: &Path) -> Option<PathBuf> {
            let exe = install_directory.join("game.exe");
            exe.is_file().then_some(exe)
        }
        fn kind(&self, app_id: &str) -> Option<String> {
            self.kinds.get(app_id).cloned()
        }
    }

    fn fixture() -> Fixture {
        Fixture {
            kinds: HashMap::new(),
        }
    }

    /// A Steam library with `apps` (id, name, folder, StateFlags, has an exe).
    fn library(apps: &[(&str, &str, &str, u32, bool)]) -> (Cleanup, PathBuf) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hydra-steam-import-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let library = dir.join("lib");
        let steamapps = library.join("steamapps");
        std::fs::create_dir_all(steamapps.join("common")).unwrap();
        for (id, name, folder, flags, exe) in apps {
            std::fs::write(
                steamapps.join(format!("appmanifest_{id}.acf")),
                format!(
                    "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"{folder}\"\n}}\n"
                ),
            )
            .unwrap();
            let install = steamapps.join("common").join(folder);
            std::fs::create_dir_all(&install).unwrap();
            if *exe {
                std::fs::write(install.join("game.exe"), b"").unwrap();
            }
        }
        (Cleanup(dir), library)
    }

    /// Removes the temp library when dropped.
    struct Cleanup(PathBuf);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn db() -> std::sync::Arc<Db> {
        crate::self_hosted::test_server::temp_db()
    }

    fn put(db: &Db, id: &str, game: Value) {
        db.put_in(keys::GAMES, &keys::game("steam", id), &game)
            .unwrap();
    }

    fn get(db: &Db, id: &str) -> Obj {
        db.get_in(keys::GAMES, &keys::game("steam", id)).unwrap()
    }

    #[test]
    fn a_v4_game_gets_its_executable_and_one_without_keeps_playing_through_steam() {
        let (_l, lib) = library(&[
            ("10", "Linked", "linked", 4, true),
            ("20", "No exe", "noexe", 4, false),
            ("30", "User exe", "user", 4, true),
            ("40", "Deleted", "deleted", 4, true),
            ("50", "Imported", "imported", 4, true),
        ]);
        let db = db();
        let v4 = |extra: Value| {
            let mut game = json!({ "shop": "steam", "launchThroughSteam": true, "isDeleted": false, "title": "t" });
            game.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            game
        };
        put(&db, "10", v4(json!({ "objectId": "10" })));
        put(&db, "20", v4(json!({ "objectId": "20" })));
        put(
            &db,
            "30",
            v4(json!({ "objectId": "30", "executablePath": "/mine.exe" })),
        );
        put(
            &db,
            "40",
            v4(json!({ "objectId": "40", "isDeleted": true })),
        );
        put(
            &db,
            "50",
            v4(json!({ "objectId": "50", "hasActiveSteamImport": true })),
        );
        let result = link_launch_through_steam(&db, std::slice::from_ref(&lib), &fixture());
        assert_eq!(result.linked.len(), 1);
        assert_eq!(result.unresolved, 1);
        let linked = get(&db, "10");
        assert!(
            text(&linked, "executablePath").is_some_and(|p| p.ends_with("game.exe")),
            "{linked:?}"
        );
        assert!(!launches_through_steam(&linked));
        let fallback = get(&db, "20");
        assert!(launches_through_steam(&fallback));
        assert_eq!(
            launch_url(&fallback).as_deref(),
            Some("steam://rungameid/20")
        );
        assert_eq!(text(&get(&db, "30"), "executablePath"), Some("/mine.exe"));
        assert!(text(&get(&db, "40"), "executablePath").is_none());
        assert!(text(&get(&db, "50"), "executablePath").is_none());
    }

    #[test]
    fn the_import_links_library_games_and_skips_tools_and_partial_installs() {
        let (_l, lib) = library(&[
            ("100", "Game", "game", 4, true),
            ("200", "No exe", "noexe", 4, false),
            ("300", "Mine", "mine", 4, true),
            ("400", "Updating", "upd", 2, true),
            ("1493710", "Proton Experimental", "proton", 4, false),
            ("500", "Typed tool", "tool", 4, false),
            ("600", "Account import", "account", 4, true),
            ("700", "Played", "played", 4, true),
            ("800", "Played, no exe", "playednoexe", 4, false),
        ]);
        let db = db();
        put(
            &db,
            "100",
            json!({ "shop": "steam", "objectId": "100", "isDeleted": false }),
        );
        put(
            &db,
            "200",
            json!({ "shop": "steam", "objectId": "200", "isDeleted": false }),
        );
        put(
            &db,
            "300",
            json!({ "shop": "steam", "objectId": "300", "isDeleted": false, "executablePath": "/x.exe" }),
        );
        put(
            &db,
            "600",
            json!({ "shop": "steam", "objectId": "600", "isDeleted": false, "hasActiveSteamImport": true }),
        );
        for id in ["700", "800"] {
            put(
                &db,
                id,
                json!({ "shop": "steam", "objectId": id, "isDeleted": false, "playTimeInMilliseconds": 3_600_000 }),
            );
        }
        let api = HydraApi::for_tests("http://127.0.0.1:9", "importer");
        let mut resolver = fixture();
        resolver.kinds.insert("500".into(), "tool".into());
        let result = import_installed(&db, &api, &[lib], &resolver);
        // 100, 200, 300, 600, 700, 800 (400 isn't fully installed; the
        // tools are left out)
        assert_eq!(result.total, 6, "{result:?}");
        assert_eq!(result.linked.len(), 4, "{result:?}");
        assert!(result.added.is_empty());
        let game = get(&db, "100");
        assert!(flag(&game, MARKER));
        assert!(text(&game, "executablePath").is_some());
        assert!(launches_through_steam(&get(&db, "200")));
        // the user's own link is untouched, unmarked
        let mine = get(&db, "300");
        assert_eq!(text(&mine, "executablePath"), Some("/x.exe"));
        assert!(!flag(&mine, MARKER));
        // a game of the Steam account import is steam_link's
        let account = get(&db, "600");
        assert!(!flag(&account, MARKER));
        assert!(text(&account, "executablePath").is_none());
        // Hydra counted its time: linked, unmarked (Steam's total would
        // count those sessions again), unless it needs the marker to play
        let played = get(&db, "700");
        assert!(text(&played, "executablePath").is_some());
        assert!(!flag(&played, MARKER));
        assert!(launches_through_steam(&get(&db, "800")));
    }

    #[test]
    fn a_moved_game_is_linked_again_and_an_updating_one_stays_playable() {
        // Steam moved 91 (its old folder is gone, the library is there);
        // 92 is being updated (StateFlags without the installed bit)
        let (_l, lib) = library(&[
            ("91", "Moved", "moved-new", 4, true),
            ("92", "Updating", "updating", 1026, false),
        ]);
        let db = db();
        let stale = lib.join("steamapps/common/moved-old/game.exe");
        put(
            &db,
            "91",
            json!({ "shop": "steam", "objectId": "91", "launchThroughSteam": true, "executablePath": stale.to_string_lossy() }),
        );
        let linked = link_launch_through_steam(&db, std::slice::from_ref(&lib), &fixture());
        assert_eq!(linked.linked.len(), 1, "{linked:?}");
        let moved = get(&db, "91");
        assert!(text(&moved, "executablePath").is_some_and(|p| p.contains("moved-new")));
        let updating = json!({ "shop": "steam", "objectId": "92", "launchThroughSteam": true });
        assert!(!row_loses_marker(
            updating.as_object().unwrap(),
            false,
            &mut Some(vec![lib.clone()])
        ));
    }

    #[test]
    fn a_row_loses_the_marker_once_steam_cant_play_the_game() {
        let (_l, lib) = library(&[("70", "Installed", "installed", 4, false)]);
        let game = |v: Value| v.as_object().unwrap().clone();
        let marked =
            |id: &str| json!({ "shop": "steam", "objectId": id, "launchThroughSteam": true });
        let libraries = || Some(vec![lib.clone()]);
        // installed in Steam, no executable: keeps playing through steam://
        assert!(!row_loses_marker(
            &game(marked("70")),
            false,
            &mut libraries()
        ));
        // Steam doesn't have it (uninstalled, or no Steam at all)
        assert!(row_loses_marker(
            &game(marked("80")),
            false,
            &mut libraries()
        ));
        assert!(row_loses_marker(
            &game(marked("70")),
            false,
            &mut Some(Vec::new())
        ));
        // Steam's own folder missing (Steam uninstalled): nothing plays it
        let gone = || Some(vec![PathBuf::from("/nonexistent/hydra-steam-root")]);
        assert!(row_loses_marker(&game(marked("70")), false, &mut gone()));
        // a library that isn't mounted may hold it: kept
        let offline = || {
            Some(vec![
                lib.clone(),
                PathBuf::from("/nonexistent/hydra-steam-lib"),
            ])
        };
        assert!(!row_loses_marker(
            &game(marked("80")),
            false,
            &mut offline()
        ));
        // its executable was found gone: the stale path would fail the launch
        let mut linked = marked("70");
        linked["executablePath"] = json!("/gone/game.exe");
        assert!(row_loses_marker(
            &game(linked.clone()),
            true,
            &mut libraries()
        ));
        assert!(!row_loses_marker(&game(linked), false, &mut libraries()));
        // an unmarked game is upstream's
        assert!(!row_loses_marker(
            &game(json!({ "shop": "steam", "objectId": "80" })),
            true,
            &mut libraries()
        ));
    }

    #[test]
    fn known_tools_are_recognised_by_name() {
        assert!(is_known_tool("Proton 9.0"));
        assert!(is_known_tool("Proton"));
        assert!(is_known_tool("Steam Linux Runtime 3.0 (sniper)"));
        assert!(is_known_tool("Steamworks Common Redistributables"));
        assert!(!is_known_tool("Protonaut"));
        assert!(!is_known_tool("Portal 2"));
    }

    #[test]
    fn only_a_marked_game_without_an_executable_plays_through_steam() {
        let game = |v: Value| v.as_object().unwrap().clone();
        assert!(launches_through_steam(&game(
            json!({ "shop": "steam", "objectId": "70", "launchThroughSteam": true })
        )));
        for other in [
            json!({ "shop": "steam", "objectId": "70" }),
            json!({ "shop": "steam", "objectId": "70", "launchThroughSteam": true, "executablePath": "/a" }),
            json!({ "shop": "steam", "objectId": "70", "launchThroughSteam": true, "isDeleted": true }),
            json!({ "shop": "epic", "objectId": "70", "launchThroughSteam": true }),
            json!({ "shop": "steam", "objectId": "x;y", "launchThroughSteam": true }),
        ] {
            assert!(!launches_through_steam(&game(other.clone())), "{other}");
        }
    }
}
