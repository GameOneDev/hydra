//! Fork: Steam games the Steam client manages (v4's `launchThroughSteam`),
//! around `hydra_core::steam_import`:
//!
//! - [`startup`]: the v4 games without an executable get theirs;
//! - [`play_through_steam`]: the ones that still have none play through
//!   `steam://rungameid/<id>`;
//! - [`import`]: the library's one-click Steam import (every OS);
//! - their Steam playtime from this computer's Steam client
//!   (`hydra_core::steam_local_playtime`), at startup and after an import.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::App;
use serde_json::Value;

use crate::app::{tr, tr_with};
use crate::components::toast;
use crate::{app, ui_thread};

static IMPORTING: AtomicBool = AtomicBool::new(false);

/// The one-click import is running.
pub fn is_importing() -> bool {
    IMPORTING.load(Ordering::Relaxed)
}

/// Once after the library's start: links the v4 games, then their
/// follow-ups (achievements, the "environment-changed" cloud sync).
pub fn startup() {
    let (db, api) = (app::db(), app::api());
    hydra_core::steam_local_playtime::install(db.clone(), || {
        ui_thread::invoke(crate::shell::reload_library)
    });
    let spawned = std::thread::Builder::new()
        .name("steam-import-link".into())
        .spawn(move || {
            // Steam's count of the games it manages first (reloads the
            // library when it changed): the link may wait for the library
            // sync's catalogue
            hydra_core::steam_local_playtime::refresh();
            let linked = hydra_core::steam_import::link_detected(&db, &api);
            if linked.linked.is_empty() {
                return;
            }
            super::achievements::after_scan(&linked.linked, &[]);
            ui_thread::invoke(crate::shell::reload_library);
        });
    if let Err(error) = spawned {
        log::warn!(target: "steam-import", "startup link: {error}");
    }
}

/// Plays a v4 Steam game without an executable through Steam (true), as
/// v4 did; false for any other game. The process watcher doesn't track
/// it (no executable): its time is Steam's.
pub fn play_through_steam(game: Option<&Value>, cx: &mut App) -> bool {
    let Some(url) = game
        .and_then(Value::as_object)
        .and_then(hydra_core::steam_import::launch_url)
    else {
        return false;
    };
    ui_thread::spawn(
        "launch-through-steam",
        move || hydra_launch::steam_protocol::open_external(&url),
        |opened, cx| {
            super::games::track_launch(hydra_analytics::Shop::Steam, opened);
            if !opened {
                toast::error_with(
                    tr("game_details.executable_not_found_title"),
                    tr("game_details.executable_not_found_description"),
                    toast::DEFAULT_MS,
                    cx,
                );
            }
        },
    );
    let _ = cx;
    true
}

/// The library's Steam import: adds or links every game the Steam client
/// installed. Not while a scan runs (both write executables and register
/// games).
pub fn import(cx: &mut App) {
    if crate::library_modals::is_scanning(cx) {
        toast::warning(tr("library.import_steam_games_scan_running"), cx);
        return;
    }
    if IMPORTING.swap(true, Ordering::SeqCst) {
        return;
    }
    cx.refresh_windows();
    let (db, api) = (app::db(), app::api());
    ui_thread::spawn(
        "steam-import",
        move || {
            let imported = hydra_core::steam_import::import_detected(&db, &api);
            // the imported games' Steam playtime (the library reloads after)
            hydra_core::steam_local_playtime::apply_detected(&db);
            // the batch follow-ups, as after a scan (the games without an
            // executable have no environment to sync)
            let linked: Vec<_> = imported
                .linked
                .iter()
                .filter(|g| !g.executable_path.is_empty())
                .cloned()
                .collect();
            super::achievements::after_scan(&linked, &imported.added);
            imported
        },
        |imported, cx| {
            IMPORTING.store(false, Ordering::SeqCst);
            crate::shell::reload_library(cx);
            let added = imported.added.len();
            if added > 0 {
                toast::success(
                    tr_with(
                        "library.import_steam_games_success",
                        &[("count", (added as i64).into())],
                    ),
                    cx,
                );
            } else if imported.failed > 0 {
                toast::warning(
                    tr_with(
                        "library.import_steam_games_failed",
                        &[("count", (imported.failed as i64).into())],
                    ),
                    cx,
                );
            } else if imported.total > 0 {
                toast::success(tr("library.import_steam_games_up_to_date"), cx);
            } else {
                toast::warning(tr("library.import_steam_games_none_found"), cx);
            }
            if added == 0 && imported.failed > 0 {
                // the warning toast said it; "no results" would be wrong
                cx.refresh_windows();
                return;
            }
            let (title, description) = if added > 0 {
                (
                    "notifications.steam_import_complete_title",
                    "notifications.steam_import_complete_description",
                )
            } else {
                (
                    "notifications.steam_import_no_results_title",
                    "notifications.steam_import_no_results_description",
                )
            };
            super::notify::create_local(
                "STEAM_IMPORT_COMPLETE",
                &tr(title),
                &tr_with(description, &[("count", (added as i64).into())]),
                None,
                Some("/library"),
            );
            cx.refresh_windows();
        },
    );
}
