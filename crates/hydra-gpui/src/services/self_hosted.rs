//! Fork: the self-hosted server's status for the UI (the title bar's pill,
//! the settings page), and what follows a change of server or of what it
//! offers:
//!
//! - a URL change: the user is fetched again, so `/profile/me` gains or
//!   loses the synthetic subscription;
//! - either change: every hook registered with [`on_server_change`] runs
//!   (the ported features resync: they re-read the server, resume what they
//!   held, re-prepare what depends on a feature that appeared).
//!
//! Views that depend on a feature observe [`status`] and read
//! [`SelfHostedStatus::offers`].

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
/// (always, without a server), and the features it trusts.
fn snapshot() -> (Option<String>, bool, BTreeSet<String>) {
    let state = self_hosted::state();
    let ready = !state.is_enabled() || state.has_capabilities();
    let offered = if state.has_capabilities() {
        state
            .capabilities
            .map(|caps| caps.features)
            .unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    (state.url, ready, offered)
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
    let entity = cx.new(|_| SelfHostedStatus {
        status: Status::disabled(),
        url: None,
        offered: BTreeSet::new(),
    });
    cx.set_global(StatusGlobal {
        entity,
        hooks: Vec::new(),
    });
    self_hosted::on_change(|| {
        ui_thread::invoke(|cx| {
            let fresh = self_hosted::status();
            let (url, _ready, offered) = snapshot();
            let entity = status(cx);
            let change = {
                let model = entity.read(cx);
                diff((&model.url, &model.offered), (&url, &offered))
            };
            entity.update(cx, |model, cx| {
                model.status = fresh;
                model.url = url;
                model.offered = offered;
                cx.notify();
            });
            // a new server (or none): the synthetic subscription follows
            if change.url_changed {
                app::reapply_stored_user(cx);
            }
            if change.url_changed {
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
    self_hosted::init(&app::db());
    // the startup URL is the baseline: the startup fetch of the user already
    // follows it, and the features' own startup work reads the server then.
    // Features the first probe brings in still count as appeared.
    let initial = self_hosted::status();
    let (url, _, _) = snapshot();
    status(cx).update(cx, |model, _| {
        model.status = initial;
        model.url = url;
    });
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
}
