//! Fork: the self-hosted server's status for the UI (the title bar's pill,
//! the settings page), and what follows a URL change: the user is fetched
//! again, so `/profile/me` gains or loses the synthetic subscription.

use gpui::{App, AppContext, Entity, Global};
use hydra_core::self_hosted::{self, Status};

use crate::{app, ui_thread};

/// The last status the core reported.
pub struct SelfHostedStatus {
    pub status: Status,
}

struct StatusGlobal(Entity<SelfHostedStatus>);

impl Global for StatusGlobal {}

/// Reads the configured server, starts the monitor, and keeps
/// [`status`] current. Once, after `ui_thread::install`.
pub fn install(cx: &mut App) {
    let entity = cx.new(|_| SelfHostedStatus {
        status: Status::disabled(),
    });
    cx.set_global(StatusGlobal(entity));
    self_hosted::on_change(|| {
        ui_thread::invoke(|cx| {
            let fresh = self_hosted::status();
            let entity = status(cx);
            let url_changed = entity.read(cx).status.url != fresh.url;
            entity.update(cx, |model, cx| {
                model.status = fresh;
                cx.notify();
            });
            // a new server (or none): the synthetic subscription follows
            if url_changed {
                app::reapply_stored_user(cx);
                app::reload_user(cx);
            }
        });
    });
    self_hosted::init(&app::db());
    // the startup URL is the baseline: the startup fetch of the user already
    // follows it
    let initial = self_hosted::status();
    status(cx).update(cx, |model, _| model.status = initial);
}

/// The status entity views observe.
pub fn status(cx: &App) -> Entity<SelfHostedStatus> {
    cx.global::<StatusGlobal>().0.clone()
}
