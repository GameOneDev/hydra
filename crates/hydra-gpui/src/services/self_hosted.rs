//! Fork: the self-hosted server's status for the UI (the title bar's pill,
//! the settings page), and what follows a change of server or of what it
//! offers:
//!
//! - a URL change: the user is fetched again, so `/profile/me` gains or
//!   loses the synthetic subscription;
//! - a new server (once it answers), its removal, or a feature the library
//!   sync depends on appearing: the library (upload, the hidden-games
//!   migration and reconcile and the server's artwork in its merge) and the download sources are
//!   synced again ([`Resync`]), after the user;
//! - either change: every hook registered with [`on_server_change`] runs
//!   (the ported features resync: they re-read the server, resume what they
//!   held, re-prepare what depends on a feature that appeared).
//!
//! Views that depend on a feature observe [`status`] and read
//! [`SelfHostedStatus::offers`].

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui::{App, AppContext, Entity, Global};
use hydra_core::self_hosted::{self, Status};

use crate::{app, ui_thread};

/// The last status the core reported.
pub struct SelfHostedStatus {
    pub status: Status,
    /// The configured server's URL (as the router has it).
    pub url: Option<String>,
    /// What the router trusts the server with now: its last answer (kept
    /// while a re-probe fails), empty before the first one.
    pub offered: BTreeSet<String>,
    /// The signed-in account is an admin of the server (it offers
    /// `admin-panel`): the settings page's "Open admin panel". Kept by
    /// `server_admin`; false until the server said so.
    pub admin: bool,
}

impl SelfHostedStatus {
    /// A server is set up and offers `feature` (see `self_hosted::offers`).
    pub fn offers(&self, feature: &str) -> bool {
        self.url.is_some() && self.offered.contains(feature)
    }
}

/// What changed, for the [`on_server_change`] hooks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerChange {
    /// Another server, or none (also the first server set up).
    pub url_changed: bool,
    /// Features the router now trusts that it didn't before (every feature
    /// of a new server, once it answers).
    pub appeared: BTreeSet<String>,
    /// Features it no longer trusts (all of them when the server is removed).
    pub gone: BTreeSet<String>,
}

impl ServerChange {
    /// `feature` became available.
    pub fn appeared(&self, feature: &str) -> bool {
        self.appeared.contains(feature)
    }

    /// Nothing a hook acts on.
    pub fn is_empty(&self) -> bool {
        !self.url_changed && self.appeared.is_empty() && self.gone.is_empty()
    }
}

type Hook = Rc<dyn Fn(&ServerChange, &mut App)>;

struct StatusGlobal {
    entity: Entity<SelfHostedStatus>,
    hooks: Vec<Hook>,
}

impl Global for StatusGlobal {}

/// The router's view now: the URL, whether the server's answer is known
/// (always, without a server), and the features it trusts (not those it is
/// too old for: they appear once the server is updated).
fn snapshot() -> (Option<String>, bool, BTreeSet<String>) {
    let state = self_hosted::state();
    let ready = !state.is_enabled() || state.has_capabilities();
    let offered = state.usable_features();
    (state.url, ready, offered)
}

/// The features whose appearance resyncs the library at the same URL.
const LIBRARY_FEATURES: [&str; 3] = ["download-sources", "hidden-games", "custom-artwork"];

/// When the library and the download sources are synced again. The startup
/// URL is the baseline (the startup sync follows it, and its server
/// requests wait for the first probe), and so is its first answer, unless
/// it came after the startup sync stopped waiting. Then: another URL once
/// its server has answered (or at once, for none), and at the same URL a
/// library feature it didn't offer before. A server that comes back with
/// the same features changes nothing. A resync stays owed until it runs
/// (the user's fetch before it can fail).
#[derive(Default)]
struct Resync {
    /// The URL the library was last synced against.
    synced: Option<String>,
    /// What that server offered at the last answer (`None`: no answer yet).
    known: Option<BTreeSet<String>>,
    /// Due, not run yet.
    owed: bool,
}

impl Resync {
    fn baseline(url: Option<String>) -> Resync {
        Resync {
            synced: url,
            known: None,
            owed: false,
        }
    }

    /// Takes in the router's view; true when a resync is due now (it stays
    /// due until [`Resync::ran`]). `late`: the startup sync no longer
    /// waits for the first answer.
    fn step(
        &mut self,
        url: &Option<String>,
        ready: bool,
        offered: &BTreeSet<String>,
        late: bool,
    ) -> bool {
        if !ready {
            return false;
        }
        let library = |set: &BTreeSet<String>| LIBRARY_FEATURES.iter().any(|f| set.contains(*f));
        let due = if *url != self.synced {
            self.synced = url.clone();
            true
        } else {
            match &self.known {
                Some(known) => LIBRARY_FEATURES
                    .iter()
                    .any(|f| offered.contains(*f) && !known.contains(*f)),
                // the first answer: the startup sync used it, unless late
                None => late && library(offered),
            }
        };
        self.known = Some(offered.clone());
        self.owed |= due;
        self.owed
    }

    fn ran(&mut self) {
        self.owed = false;
    }
}

thread_local! {
    /// UI thread only.
    static RESYNC: RefCell<Resync> = RefCell::default();
    /// When the startup sync began waiting for the first answer.
    static STARTED: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// The library and the download sources against the server now (the
/// user was just fetched again, so the subscription follows it).
fn resync_library(cx: &mut App) {
    RESYNC.with(|r| r.borrow_mut().ran());
    log::info!("self-hosted: syncing the library and download sources again");
    super::library_sync::upload_games_batch(cx);
    super::library_sync::sync_download_sources_from_api(
        super::library_sync::has_active_subscription(),
    );
}

/// What changed between two snapshots.
fn diff(
    before: (&Option<String>, &BTreeSet<String>),
    after: (&Option<String>, &BTreeSet<String>),
) -> ServerChange {
    // another server: everything it offers is new, everything the old one
    // offered is gone, even a feature both have
    if before.0 != after.0 {
        return ServerChange {
            url_changed: true,
            appeared: after.1.clone(),
            gone: before.1.clone(),
        };
    }
    ServerChange {
        url_changed: false,
        appeared: after.1.difference(before.1).cloned().collect(),
        gone: before.1.difference(after.1).cloned().collect(),
    }
}

/// Reads the configured server, starts the monitor, and keeps
/// [`status`] current. Once, after `ui_thread::install`.
pub fn install(cx: &mut App) {
    STARTED.with(|s| s.set(Some(std::time::Instant::now())));
    let entity = cx.new(|_| SelfHostedStatus {
        status: Status::disabled(),
        url: None,
        offered: BTreeSet::new(),
        admin: false,
    });
    cx.set_global(StatusGlobal {
        entity,
        hooks: Vec::new(),
    });
    // the title bar's friends bar (fork, not self-hosted, installed here so
    // upstream's startup stays untouched)
    super::online_friends::install(cx);
    self_hosted::on_change(|| {
        ui_thread::invoke(|cx| {
            let fresh = self_hosted::status();
            let (url, ready, offered) = snapshot();
            let entity = status(cx);
            let change = {
                let model = entity.read(cx);
                diff((&model.url, &model.offered), (&url, &offered))
            };
            let (url_now, offered_now) = (url.clone(), offered.clone());
            entity.update(cx, |model, cx| {
                model.status = fresh;
                model.url = url;
                model.offered = offered;
                cx.notify();
            });
            let late = STARTED.with(|s| {
                s.get()
                    .is_none_or(|at| at.elapsed() > self_hosted::FIRST_PROBE_WAIT)
            });
            let resync = RESYNC.with(|r| r.borrow_mut().step(&url_now, ready, &offered_now, late));
            // a new server (or none): the synthetic subscription follows
            if change.url_changed {
                app::reapply_stored_user(cx);
            }
            if resync && app::api().is_logged_in() {
                app::reload_user_then(cx, resync_library);
            } else if change.url_changed {
                app::reload_user(cx);
            }
            if !change.is_empty() {
                log::info!(
                    "self-hosted: server change (new URL: {}, appeared: {:?}, gone: {:?})",
                    change.url_changed,
                    change.appeared,
                    change.gone
                );
                let hooks = cx.global::<StatusGlobal>().hooks.clone();
                for hook in hooks {
                    hook(&change, cx);
                }
            }
        });
    });
    register_hooks(cx);
    self_hosted::hidden_games::install(app::api(), app::db());
    self_hosted::mirror::install(app::api());
    self_hosted::playtime::install(app::api());
    self_hosted::init(&app::db());
    // the startup URL is the baseline: the startup fetch of the user already
    // follows it, and the features' own startup work reads the server then.
    // Features the first probe brings in still count as appeared.
    let initial = self_hosted::status();
    let (url, _, _) = snapshot();
    RESYNC.with(|r| *r.borrow_mut() = Resync::baseline(url.clone()));
    status(cx).update(cx, |model, _| {
        model.status = initial;
        model.url = url;
    });
}

/// A self-hosted server (if one is set up) stores this game's v2 cloud
/// saves: the per-shop capability (always, without a server). The UI's
/// check, without waiting for the first probe.
pub fn stores_v2(shop: &str, object_id: &str) -> bool {
    let recompilation =
        hydra_cloud_save::recompilation::parse_cloud_save_object_id(shop, object_id).is_some();
    self_hosted::cloud_saves::supports_v2(shop, recompilation)
}

/// The hooks the ported features need on a change of server or features.
fn register_hooks(cx: &mut App) {
    // the admin role follows the server: gone with it (and its window),
    // asked again when the server offers the panel
    on_server_change(cx, super::server_admin::on_server_change);
    // a server now taking souvenirs (a new one included): the account's
    // visibility goes to it, paused uploads resume and the running games'
    // Wayland shares are prepared (the gates read it live; emulator tracking
    // is read at each launch)
    on_server_change(cx, |change, cx| {
        if !change.appeared.contains(self_hosted::souvenirs::FEATURE) {
            return;
        }
        if let Some(user) = app::user_details().filter(|_| app::api().is_logged_in()) {
            self_hosted::souvenirs::mirror_visibility(app::api(), &user);
            crate::souvenir_sync::on_user_refreshed(&user);
        }
        crate::screenshots::on_souvenirs_appeared();
        cx.refresh_windows();
    });
    // the screenshot copies that wait for a server keeping them
    on_server_change(cx, |change, _| {
        if change
            .appeared
            .contains(self_hosted::hd_screenshots::FEATURE)
        {
            crate::screenshots::hd_copy::wake();
        }
    });
    // the achievement resets the server hasn't got yet go again
    on_server_change(cx, |change, _| {
        if change.url_changed || change.appeared.contains(self_hosted::mirror::FEATURE) {
            self_hosted::mirror::retry_resets(&app::api());
        }
    });
    // the souvenirs resets asked to delete while the server was too old for
    // souvenirs go once it takes them
    on_server_change(cx, |change, _| {
        if change.appeared.contains(self_hosted::souvenirs::FEATURE) {
            self_hosted::mirror::purge_souvenirs(&app::api());
        }
    });
    // the game page's cloud save panel re-reads its eligibility
    on_server_change(cx, |change, _| {
        let cloud = |set: &BTreeSet<String>| set.iter().any(|f| f.starts_with("cloud-saves-v2"));
        if change.url_changed || cloud(&change.appeared) || cloud(&change.gone) {
            crate::cloud_save::page::refresh_game();
        }
    });
    // the emulation saves' sections and tabs show or hide; the open lists
    // load again (Big Picture's section reloads when it draws)
    on_server_change(cx, |change, cx| {
        let emulation = |set: &BTreeSet<String>| set.contains("emulation-saves");
        if change.url_changed || emulation(&change.appeared) || emulation(&change.gone) {
            let (game, detail) = crate::emulation_saves::with(|s| {
                (!s.game.object_id.is_empty(), !s.detail.system.is_empty())
            });
            if game {
                crate::emulation_saves::game_load(cx);
            }
            if detail {
                crate::emulation_saves::detail_load_cloud(cx);
            }
            cx.refresh_windows();
        }
    });
}

/// Emulation saves can reach their store: always without a server, with
/// one only once it advertised `emulation-saves`. False hides the cloud
/// sections instead of showing the Hydra Cloud upgrade (a server's gap
/// isn't a missing subscription).
pub fn emulation_saves_available() -> bool {
    hydra_core::self_hosted::supports("emulation-saves")
}

/// A Steam sync read `app`'s achievements (into the memory store).
pub fn steam_read(read: &std::sync::Mutex<Vec<String>>, app: &str) {
    if self_hosted::is_enabled()
        && let Ok(mut read) = read.lock()
    {
        read.push(app.to_string());
    }
}

/// The server's copies of the Steam unlocks of the games `read` holds,
/// after the library merge gave them their remote ids: only when the merge
/// ran for the account the sync started with (`generation`), never in a dry
/// run.
pub fn mirror_steam(
    api: &hydra_core::api::HydraApi,
    read: &std::sync::Mutex<Vec<String>>,
    dry_run: bool,
    generation: u64,
    merged: bool,
) {
    let apps = read
        .lock()
        .map(|mut r| std::mem::take(&mut *r))
        .unwrap_or_default();
    if !dry_run && merged && api.is_generation_current(generation) {
        self_hosted::mirror::steam(api.auth_context(), apps);
    }
}

fn core_context(auth: &hydra_epic::session::AuthContext) -> hydra_core::api::AuthContext {
    hydra_core::api::AuthContext {
        environment: auth.environment.clone(),
        user_id: auth.user_id.clone(),
    }
}

/// The unlocks an Epic sync collected, named by their `externalId` (as v4
/// sent them), with their times in milliseconds; games without collected
/// unlocks are left out.
pub fn epic_unlocks(
    games: &[hydra_epic::library::SnapshotGame],
) -> Vec<(String, Vec<hydra_core::achievement_store::StoredUnlock>)> {
    games
        .iter()
        .filter_map(|game| {
            let Some(Some(list)) = &game.achievements else {
                return None;
            };
            let unlocks: Vec<_> = list
                .iter()
                .filter_map(|a| {
                    let at = chrono::DateTime::parse_from_rfc3339(&a.unlock_time).ok()?;
                    Some(hydra_core::achievement_store::StoredUnlock::new(
                        a.external_id.clone(),
                        at.timestamp_millis(),
                    ))
                })
                .collect();
            (!unlocks.is_empty()).then(|| (game.object_id(), unlocks))
        })
        .collect()
}

/// Keeps an Epic sync's unlocks for the server until its library merge
/// (not in a dry run).
pub fn stash_epic_achievements(
    auth: &hydra_epic::session::AuthContext,
    games: &[hydra_epic::library::SnapshotGame],
) {
    if self_hosted::is_enabled() && !hydra_epic::runtime::dry_run() {
        self_hosted::mirror::stash_epic(&core_context(auth), epic_unlocks(games));
    }
}

/// The Epic sync's library merge is done: its unlocks go to the server.
pub fn flush_epic_achievements(auth: &hydra_epic::session::AuthContext) {
    self_hosted::mirror::flush_epic(&core_context(auth));
}

/// The achievement reset asks whether the souvenirs go too (a checkbox,
/// checked) when the server keeps souvenirs. Not for a classic: its
/// checkbox is RetroAchievements' confirmation, and it always removes them.
/// Unchecked, the server's and the local souvenirs stay; official's reset
/// is the same either way.
pub fn reset_souvenirs_choice(classic: bool) -> bool {
    !classic && self_hosted::offers("souvenirs")
}

/// The reset's description with the checkbox: the souvenirs left out.
pub fn reset_description(shop: &str, title: &str) -> gpui::SharedString {
    app::tr_with(
        if shop == "steam" {
            "game_details.reset_achievements_hydra_description"
        } else {
            "game_details.reset_achievements_description"
        },
        &[("game", title.to_string().into())],
    )
}

/// The status entity views observe.
pub fn status(cx: &App) -> Entity<SelfHostedStatus> {
    cx.global::<StatusGlobal>().entity.clone()
}

/// Runs `hook` on the UI thread after every change of server or of what it
/// offers (not on a probe that only confirms what was known). Register at
/// startup, after [`install`].
pub fn on_server_change(cx: &mut App, hook: impl Fn(&ServerChange, &mut App) + 'static) {
    cx.global_mut::<StatusGlobal>().hooks.push(Rc::new(hook));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(features: &[&str]) -> BTreeSet<String> {
        features.iter().map(|f| f.to_string()).collect()
    }

    #[test]
    fn the_library_resyncs_on_a_new_server_or_a_new_library_feature() {
        let a = Some("https://a.example".to_string());
        let b = Some("https://b.example".to_string());
        let all = set(&["download-sources", "hidden-games", "souvenirs"]);
        // the startup server's first answer is the baseline
        let mut r = Resync::baseline(a.clone());
        assert!(!r.step(&a, false, &set(&[]), false));
        assert!(!r.step(&a, true, &all, false));
        // the same answer, or the server coming back: nothing
        assert!(!r.step(&a, true, &all, false));
        // a new server waits for its answer, then resyncs once
        assert!(!r.step(&b, false, &set(&[]), false));
        assert!(r.step(&b, true, &set(&["souvenirs"]), false));
        r.ran();
        assert!(!r.step(&b, true, &set(&["souvenirs"]), false));
        // an upgrade that adds a library feature resyncs; another doesn't
        assert!(!r.step(&b, true, &set(&["souvenirs", "banners"]), false));
        assert!(r.step(
            &b,
            true,
            &set(&["souvenirs", "banners", "hidden-games"]),
            false
        ));
        r.ran();
        // so does the server's artwork (the merge reads it)
        assert!(r.step(
            &b,
            true,
            &set(&["souvenirs", "banners", "hidden-games", "custom-artwork"]),
            false
        ));
        r.ran();
        // removing the server resyncs at once
        assert!(r.step(&None, true, &set(&[]), false));
        r.ran();
        // A, then B, then A again before B answered: nothing
        let mut r = Resync::baseline(a.clone());
        assert!(!r.step(&a, true, &all, false));
        assert!(!r.step(&b, false, &set(&[]), false));
        assert!(!r.step(&a, true, &all, false));
        // no server at startup, one set up later
        let mut r = Resync::baseline(None);
        assert!(!r.step(&None, true, &set(&[]), false));
        assert!(r.step(&a, true, &all, false));
        r.ran();
        // a first answer after the startup sync gave up waiting resyncs
        let mut r = Resync::baseline(a.clone());
        assert!(!r.step(&a, false, &set(&[]), true));
        assert!(r.step(&a, true, &all, true));
        r.ran();
        // (one with no library feature doesn't)
        let mut r = Resync::baseline(a.clone());
        assert!(!r.step(&a, true, &set(&["souvenirs"]), true));
        // a resync owed stays due until it ran (the user's fetch failed)
        let mut r = Resync::baseline(None);
        assert!(r.step(&a, true, &all, false));
        assert!(r.step(&a, true, &all, false));
        r.ran();
        assert!(!r.step(&a, true, &all, false));
    }

    #[test]
    fn a_change_names_what_appeared_and_what_went() {
        let url = Some("https://cloud.example.com".to_string());
        // the first answer of the startup server: its features appear
        let first = diff((&url, &set(&[])), (&url, &set(&["souvenirs", "banners"])));
        assert!(!first.url_changed);
        assert!(first.appeared("souvenirs"));
        assert!(first.gone.is_empty());
        // the same answer again: nothing to do
        let same = diff((&url, &set(&["souvenirs"])), (&url, &set(&["souvenirs"])));
        assert!(same.is_empty());
        // the server is removed: everything goes
        let removed = diff((&url, &set(&["souvenirs"])), (&None, &set(&[])));
        assert!(removed.url_changed);
        assert_eq!(removed.gone, set(&["souvenirs"]));
        // an upgrade adds one
        let upgrade = diff(
            (&url, &set(&["souvenirs"])),
            (&url, &set(&["souvenirs", "screenshots-hd"])),
        );
        assert_eq!(upgrade.appeared, set(&["screenshots-hd"]));
        // a switch to another server that has answered already: its
        // features count as new even when the old one had them too
        let other = Some("https://other.example".to_string());
        let switch = diff((&url, &set(&["souvenirs"])), (&other, &set(&["souvenirs"])));
        assert!(switch.url_changed);
        assert_eq!(switch.appeared, set(&["souvenirs"]));
        assert_eq!(switch.gone, set(&["souvenirs"]));
    }

    #[test]
    fn epic_unlocks_keep_collected_lists_by_external_id() {
        use hydra_epic::library::{SnapshotAchievement, SnapshotGame};
        let game = |id: &str, achievements| SnapshotGame {
            namespace: "ns".into(),
            catalog_item_id: id.into(),
            artifact_ids: vec![],
            name: id.into(),
            play_time_in_seconds: 0,
            achievements,
            dlcs: None,
        };
        let unlock = |id: &str, at: &str| SnapshotAchievement {
            external_set_id: "set".into(),
            external_id: id.into(),
            unlock_time: at.into(),
        };
        let games = vec![
            game(
                "a",
                Some(Some(vec![
                    unlock("ach_1", "2024-01-02T03:04:05.000Z"),
                    unlock("bad", "not a time"),
                ])),
            ),
            // pending, never collected, or empty: nothing
            game("b", Some(None)),
            game("c", None),
            game("d", Some(Some(vec![]))),
        ];
        let unlocks = epic_unlocks(&games);
        assert_eq!(unlocks.len(), 1);
        assert_eq!(unlocks[0].0, "ns:a");
        assert_eq!(unlocks[0].1.len(), 1);
        assert_eq!(unlocks[0].1[0].name, "ach_1");
        assert_eq!(unlocks[0].1[0].unlock_time, 1_704_164_645_000);
    }
}
