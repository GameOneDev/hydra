//! Fork: the server fixes launcher 5.x depends on. hydra-server 4.4.x
//! advertises the same base features as 5.x, but without the fixes 5.x
//! needs (cloud save uploads after the first fail with "snapshot is
//! inconsistent", download source deletes do nothing, unfinished emulation
//! saves vanish, souvenirs lack the shop and catalogue data and ignore
//! `removeSouvenirs`). From 5.0.2 the server also advertises one name per
//! fix ([`REQUIREMENTS`]).
//!
//! A base feature whose fix the server doesn't advertise is held back:
//! [`super::State::supports`] says no, so the router, every gate and the
//! UI treat it as not offered, and the settings page says the server is too
//! old for it ([`outdated`]). The features that ride on one (the per-shop
//! cloud saves) are held back with it.
//!
//! Without a server nothing is held back: official Hydra has them all.

use std::collections::BTreeSet;

use super::{cloud_saves, souvenirs};

/// The hydra-server release that advertises every fix.
pub const MINIMUM_VERSION: &str = "5.0.2";

pub const EMULATION_SAVES: &str = "emulation-saves";
pub const DOWNLOAD_SOURCES: &str = "download-sources";

/// Stable snapshot ids and the server's conflict check.
pub const V2_STABLE_IDS: &str = "cloud-saves-v2-stable-ids";
/// Unfinished emulation saves keep their files.
pub const EMULATION_FILE_NAMES: &str = "emulation-saves-file-names";
/// `DELETE /profile/download-sources` deletes.
pub const DOWNLOAD_SOURCES_DELETES: &str = "download-sources-deletes";
/// The shop and catalogue data, and `removeSouvenirs` on a reset.
pub const SOUVENIRS_LAUNCHER_5: &str = "souvenirs-launcher-5";

/// Each base feature and the fix name it needs.
pub const REQUIREMENTS: &[(&str, &str)] = &[
    (cloud_saves::V2, V2_STABLE_IDS),
    (EMULATION_SAVES, EMULATION_FILE_NAMES),
    (DOWNLOAD_SOURCES, DOWNLOAD_SOURCES_DELETES),
    (souvenirs::FEATURE, SOUVENIRS_LAUNCHER_5),
];

/// Features that ride on a base feature: held back with it.
pub const RIDERS: &[(&str, &str)] = &[
    (cloud_saves::V2_EPIC, cloud_saves::V2),
    (cloud_saves::V2_RECOMPILATION, cloud_saves::V2),
];

/// The fix name `feature` needs (its base's, for a rider), if any.
pub fn required_name(feature: &str) -> Option<&'static str> {
    let base = RIDERS
        .iter()
        .find(|(rider, _)| *rider == feature)
        .map_or(feature, |(_, base)| *base);
    REQUIREMENTS
        .iter()
        .find(|(name, _)| *name == base)
        .map(|(_, fix)| *fix)
}

/// A server advertising `advertised` lacks the fix `feature` needs.
pub fn is_held_back(advertised: &BTreeSet<String>, feature: &str) -> bool {
    required_name(feature).is_some_and(|fix| !advertised.contains(fix))
}

/// One of the fix names (not a feature of its own).
pub fn is_fix_name(feature: &str) -> bool {
    REQUIREMENTS.iter().any(|(_, fix)| *fix == feature)
}

/// What the server offers for real: what it advertised, without the held
/// back features and without the fix names.
pub fn usable(advertised: &BTreeSet<String>) -> BTreeSet<String> {
    advertised
        .iter()
        .filter(|feature| !is_fix_name(feature) && !is_held_back(advertised, feature))
        .cloned()
        .collect()
}

/// The base features the server advertised but that are held back, in
/// [`REQUIREMENTS`]' order (a rider isn't listed: its base is).
pub fn outdated(advertised: &BTreeSet<String>) -> Vec<&'static str> {
    REQUIREMENTS
        .iter()
        .filter(|(base, fix)| advertised.contains(*base) && !advertised.contains(*fix))
        .map(|(base, _)| *base)
        .collect()
}

/// The fix names missing for the [`outdated`] features (for the log).
pub fn missing(advertised: &BTreeSet<String>) -> Vec<&'static str> {
    REQUIREMENTS
        .iter()
        .filter(|(base, fix)| advertised.contains(*base) && !advertised.contains(*fix))
        .map(|(_, fix)| *fix)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::router::{Route, route};
    use crate::self_hosted::test_server::server_state;
    use crate::self_hosted::{ServerState, State};

    const URL: &str = "https://cloud.example.com";

    /// What hydra-server 4.4.x advertises.
    const SERVER_4_4: &[&str] = &[
        "cloud-saves-v2",
        "cloud-saves-v2-epic",
        "cloud-saves-v2-recompilation",
        "cloud-saves-legacy",
        "emulation-saves",
        "download-sources",
        "souvenirs",
        "achievements",
        "hidden-games",
    ];

    fn set(features: &[&str]) -> BTreeSet<String> {
        features.iter().map(|f| f.to_string()).collect()
    }

    fn server_5_0_2() -> Vec<&'static str> {
        let mut features = SERVER_4_4.to_vec();
        features.extend(REQUIREMENTS.iter().map(|(_, fix)| *fix));
        features
    }

    #[test]
    fn a_4_4_server_is_too_old_for_the_fixed_features() {
        let state = server_state(URL, SERVER_4_4);
        for feature in [
            "cloud-saves-v2",
            "cloud-saves-v2-epic",
            "cloud-saves-v2-recompilation",
            "emulation-saves",
            "download-sources",
            "souvenirs",
        ] {
            assert!(!state.supports(feature), "{feature}");
        }
        // the features no fix is needed for stay on
        for feature in ["cloud-saves-legacy", "achievements", "hidden-games"] {
            assert!(state.supports(feature), "{feature}");
        }
        assert_eq!(
            state.outdated_features(),
            vec![
                "cloud-saves-v2",
                "emulation-saves",
                "download-sources",
                "souvenirs"
            ]
        );
        assert_eq!(
            missing(&set(SERVER_4_4)),
            vec![
                V2_STABLE_IDS,
                EMULATION_FILE_NAMES,
                DOWNLOAD_SOURCES_DELETES,
                SOUVENIRS_LAUNCHER_5
            ]
        );
        assert_eq!(
            state.usable_features(),
            set(&["cloud-saves-legacy", "achievements", "hidden-games"])
        );
        assert!(!cloud_saves::state_supports_v2(&state, "steam", false));
    }

    #[test]
    fn a_5_0_2_server_offers_them() {
        let state = server_state(URL, &server_5_0_2());
        for feature in SERVER_4_4 {
            assert!(state.supports(feature), "{feature}");
        }
        assert!(state.outdated_features().is_empty());
        // the fix names aren't features of their own
        assert_eq!(state.usable_features(), set(SERVER_4_4));
        assert!(cloud_saves::state_supports_v2(&state, "epic", false));
        assert!(cloud_saves::state_supports_v2(&state, "steam", true));
    }

    #[test]
    fn only_the_missing_fix_holds_its_feature_back() {
        let mut features = server_5_0_2();
        features.retain(|f| *f != V2_STABLE_IDS);
        let state = server_state(URL, &features);
        assert!(!state.supports("cloud-saves-v2"));
        // the per-shop features ride on it
        assert!(!state.supports("cloud-saves-v2-epic"));
        assert!(!state.supports("cloud-saves-v2-recompilation"));
        assert!(state.supports("souvenirs"));
        assert!(state.supports("download-sources"));
        assert_eq!(state.outdated_features(), vec!["cloud-saves-v2"]);
        // a fix name alone offers nothing
        let fixes_only = server_state(URL, &[SOUVENIRS_LAUNCHER_5]);
        assert!(!fixes_only.supports("souvenirs"));
        assert!(fixes_only.outdated_features().is_empty());
        assert!(fixes_only.usable_features().is_empty());
    }

    #[test]
    fn without_a_server_everything_is_supported() {
        let official = State::default();
        for feature in server_5_0_2() {
            assert!(official.supports(feature), "{feature}");
        }
        assert!(official.outdated_features().is_empty());
        // nothing is known before the server's answer, so nothing is outdated
        let unknown = State {
            url: Some(URL.into()),
            capabilities: None,
        };
        assert!(unknown.outdated_features().is_empty());
        assert!(!unknown.supports("souvenirs"));
        // another URL's answer says nothing about this server
        let mut stale = server_state("https://other.example.com", SERVER_4_4);
        stale.url = Some(URL.into());
        assert!(stale.outdated_features().is_empty());
    }

    #[test]
    fn the_router_refuses_a_4_4_servers_cloud_saves() {
        let old = server_state(URL, SERVER_4_4);
        for path in [
            "/profile/cloud-saves/prepare-snapshot",
            "/profile/cloud-saves/snapshots?shop=steam&objectId=1",
            "/profile/cloud-saves/all-snapshots",
            "/profile/emulation-saves",
            "/profile/download-sources?take=20",
        ] {
            assert!(
                matches!(route(&old, path, None), Route::Refused(_)),
                "{path}"
            );
        }
        // never sent to official Hydra instead
        assert_ne!(
            route(&old, "/profile/cloud-saves/prepare-snapshot", None),
            Route::Official
        );
        let new = server_state(URL, &server_5_0_2());
        assert_eq!(
            route(&new, "/profile/cloud-saves/prepare-snapshot", None),
            Route::SelfHosted(URL.into())
        );
        // the rest of a 4.4 server still works
        assert_eq!(
            route(&old, "/profile/hidden-games", None),
            Route::SelfHosted(URL.into())
        );
    }

    #[test]
    fn a_4_4_servers_status_says_it_is_outdated() {
        let advertised = set(SERVER_4_4);
        assert_eq!(
            crate::self_hosted::state_after_probe(ServerState::Online, &advertised),
            ServerState::Outdated
        );
        assert_eq!(
            crate::self_hosted::state_after_probe(ServerState::Online, &set(&server_5_0_2())),
            ServerState::Online
        );
        // a failed probe is what it is
        assert_eq!(
            crate::self_hosted::state_after_probe(ServerState::Offline, &advertised),
            ServerState::Offline
        );
    }
}
