//! Every place that reads the Hydra Cloud subscription and needs the REAL
//! one, because only official Hydra provides the feature behind it. All other
//! readers take the synthetic subscription (see [`super::subscription`]) and
//! open for a self-hosted server. Fail-open risk: a new upstream gate opens
//! for self-hosted users silently, so after every upstream merge, check each
//! new subscription reader (`has_active_subscription`, `is_active`,
//! `subscription.expiresAt`, `has_subscription`) against this list. The merge
//! skill's `api_surface.py` reads it.

/// Which subscription a reader must use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Only official Hydra provides it: `is_real_active` /
    /// `has_real_active_subscription`.
    Real,
    /// The server will provide it, but the port isn't done (the flow still
    /// runs against official Hydra), so the real subscription for now. The
    /// port of the named capability switches the gate to the synthetic one.
    RealUntilPorted(&'static str),
    /// The real subscription, or the synthetic one when the server offers
    /// the named capability (`self_hosted::offers`): the feature works
    /// against either. (Not the synthetic subscription alone: it is on for
    /// any set-up server, one lacking the capability included.)
    RealOrServer(&'static str),
}

/// One reader: the file, the function or expression, and why.
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    pub file: &'static str,
    pub reader: &'static str,
    pub needs: Needs,
    pub why: &'static str,
}

pub const GATES: &[Gate] = &[
    Gate {
        file: "crates/hydra-gpui/src/screenshots/upload.rs",
        reader: "upload_quality(has_cloud_subscription)",
        needs: Needs::Real,
        why: "the CLOUD tier is stored by official Hydra; the server keeps HD copies itself",
    },
    Gate {
        file: "crates/hydra-gpui/src/screenshot_ui/review.rs",
        reader: "the 1080p option",
        needs: Needs::Real,
        why: "the CLOUD tier",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/pages/game/local_sidebar.rs",
        reader: "the 1080p option",
        needs: Needs::Real,
        why: "the CLOUD tier",
    },
    Gate {
        file: "crates/hydra-downloads/src/hosters/mod.rs",
        reader: "has_active_subscription",
        needs: Needs::Real,
        why: "VikingFile unlock uses Hydra's own hoster account",
    },
    Gate {
        file: "crates/hydra-gpui/src/game/download_flow.rs",
        reader: "ctx.subscription",
        needs: Needs::Real,
        why: "VikingFile repacks",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/recompilation/rom_sources.rs",
        reader: "ctx.subscription",
        needs: Needs::Real,
        why: "VikingFile repacks",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/modals/download_game/options.rs",
        reader: "subscription",
        needs: Needs::Real,
        why: "VikingFile repacks",
    },
    Gate {
        file: "crates/hydra-gpui/src/services/support.rs",
        reader: "support chat availability",
        needs: Needs::Real,
        why: "support is official Hydra's, for its subscribers",
    },
    Gate {
        file: "crates/hydra-core/src/support.rs",
        reader: "labels_for / identity subscription",
        needs: Needs::Real,
        why: "the support identity must not call a self-hosted user a paying subscriber",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/settings/account.rs",
        reader: "cloud_section (selfHostedRealSubscription)",
        needs: Needs::Real,
        why: "the Hydra Cloud billing lines and button are official Hydra's",
    },
    Gate {
        file: "crates/hydra-gpui/src/data.rs",
        reader: "cached_user has_subscription (title-bar Hydra Cloud mark)",
        needs: Needs::Real,
        why: "the mark shows official Hydra Cloud membership; the server has its own pill",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/profile/edit.rs",
        reader: "pick_avatar subscriber",
        needs: Needs::Real,
        why: "animated avatars are stored by official Hydra (PATCH /profile)",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/achievements.rs",
        reader: "session.has_real_subscription (compare toggle, points)",
        needs: Needs::Real,
        why: "the comparison and points come from official Hydra",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/pages/game_achievements/mod.rs",
        reader: "subscribed (points)",
        needs: Needs::Real,
        why: "the points come from official Hydra",
    },
    Gate {
        file: "crates/hydra-gpui/src/game/side_achievements.rs",
        reader: "subscribed (achievements_not_sync warning)",
        needs: Needs::RealOrServer("achievements"),
        why: "official's sync for a real subscriber; the server keeps a copy of every sync (self_hosted::mirror) and its unlocks are read back",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/pages/profile/mod.rs",
        reader: "can_view_achievements (subscribed || server_recent)",
        needs: Needs::RealOrServer("achievements"),
        why: "official's recent achievements for a subscriber; without one, the server's (self_hosted_recent, when it offers achievements)",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/pages/profile/mod.rs",
        reader: "own souvenirs_subscribed (souvenir section, sync action)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "the own souvenirs are listed from the server first (self_hosted::souvenirs::list)",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/profile/edit.rs",
        reader: "banner_clicked (self_hosted::banner::can_edit)",
        needs: Needs::RealOrServer("banners"),
        why: "official's banner for a real subscriber, the server's otherwise (official's PATCH never carries it)",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/profile/hero.rs",
        reader: "viewer_subscriber (banner button, self_hosted::banner::can_edit)",
        needs: Needs::RealOrServer("banners"),
        why: "as banner_clicked",
    },
    Gate {
        file: "crates/hydra-gpui/src/game/assets.rs",
        reader: "subscriber() / subscription_notice (artwork_syncs)",
        needs: Needs::RealOrServer("custom-artwork"),
        why: "the artwork uploads and the custom_assets_not_sync notice: with a server set up only when it offers custom-artwork (the router refuses the calls otherwise), without one a real subscription (self_hosted::artwork::syncs)",
    },
    Gate {
        file: "crates/hydra-gpui/src/services/library_sync.rs",
        reader: "can_reconcile_custom_artwork (custom-artwork reconcile)",
        needs: Needs::Real,
        why: "real && no server: the official rows' reconcile (they lack the server's artwork, a null would overwrite it); with a server the merge reconciles itself once the server's artwork is on the rows (self_hosted::artwork)",
    },
    Gate {
        file: "crates/hydra-gpui/src/services/steam_sync.rs",
        reader: "can_reconcile",
        needs: Needs::Real,
        why: "as library_sync",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/settings/integrations_steam.rs",
        reader: "can_reconcile",
        needs: Needs::Real,
        why: "as library_sync",
    },
    Gate {
        file: "crates/hydra-gpui/src/services/epic.rs",
        reader: "has_subscription",
        needs: Needs::Real,
        why: "as library_sync",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/profile/mod.rs",
        reader: "subscribed() / Sort::effective (the profile owner's official hasActiveSubscription)",
        needs: Needs::Real,
        why: "official computes the per-game achievement counts, the achievementCount sort and the comparison only for its subscribers (the owner's flag, not the viewer's)",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/profile/souvenirs.rs",
        reader: "subscribed || own_souvenirs_gate (cloud empty state, upload banner)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "the own souvenirs are listed from the server first (self_hosted::souvenirs::list)",
    },
    Gate {
        file: "crates/hydra-gpui/src/souvenir_capture.rs",
        reader: "capture (souvenirs::may_capture)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "a real subscription, or a server offering souvenirs or not answered yet (self_hosted::souvenirs::may_capture): uploads go to the server, or wait for it",
    },
    Gate {
        file: "crates/hydra-emulators/src/souvenir_config.rs",
        reader: "load_tracking (souvenirs::may_capture)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "a real subscription, or a server offering souvenirs or not answered yet (self_hosted::souvenirs::may_capture): uploads go to the server, or wait for it",
    },
    Gate {
        file: "crates/hydra-emulators/src/rpcs3_session_config.rs",
        reader: "should_keep_borderless (souvenirs::may_capture)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "a real subscription, or a server offering souvenirs or not answered yet (self_hosted::souvenirs::may_capture): uploads go to the server, or wait for it",
    },
    Gate {
        file: "crates/hydra-gpui/src/services/prefs.rs",
        reader: "tracking_change (souvenirs::may_capture_session)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "a real subscription, or a server offering souvenirs or not answered yet (self_hosted::souvenirs::may_capture): uploads go to the server, or wait for it",
    },
    Gate {
        file: "crates/hydra-gpui/src/pages/settings/mod.rs",
        reader: "content panel subscribed (souvenirs::allows_session)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "souvenir settings: a real subscription, or a server offering souvenirs (self_hosted::souvenirs::allows): uploads go to the server then",
    },
    Gate {
        file: "crates/hydra-gpui/src/big_picture/pages/settings/mod.rs",
        reader: "subscribed (souvenirs::allows_session)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "souvenir settings: a real subscription, or a server offering souvenirs (self_hosted::souvenirs::allows): uploads go to the server then",
    },
    Gate {
        file: "crates/hydra-gpui/src/screenshots/mod.rs",
        reader: "has_active_subscription (Wayland souvenir share; souvenirs::may_capture)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "a real subscription, or a server offering souvenirs or not answered yet (self_hosted::souvenirs::may_capture): uploads go to the server, or wait for it",
    },
    Gate {
        file: "crates/hydra-core/src/souvenir_worker/host.rs",
        reader: "refresh_user active (souvenirs::allows)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "Retry resumes paused souvenirs: a real subscription, or a server offering souvenirs (self_hosted::souvenirs::allows): uploads go to the server then",
    },
    Gate {
        file: "crates/hydra-core/src/souvenir_worker/host.rs",
        reader: "subscription_expiry (pause stamp)",
        needs: Needs::Real,
        why: "the synthetic subscription's fixed expiry isn't a pause stamp: a souvenir paused under it resumes when the server starts taking souvenirs (not on every refresh: souvenir_sync::on_user_refreshed)",
    },
    Gate {
        file: "crates/hydra-gpui/src/souvenir_sync.rs",
        reader: "on_user_refreshed (souvenirs::allows)",
        needs: Needs::RealOrServer("souvenirs"),
        why: "resumes paused souvenir uploads: a real subscription, or a server offering souvenirs (self_hosted::souvenirs::allows): uploads go to the server then",
    },
];

#[cfg(test)]
mod tests {
    use super::GATES;

    #[test]
    fn every_gate_names_a_file_in_the_workspace() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for gate in GATES {
            assert!(root.join(gate.file).is_file(), "{} is gone", gate.file);
        }
    }
}
