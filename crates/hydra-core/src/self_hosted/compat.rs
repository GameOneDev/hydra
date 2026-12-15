//! Fork: what the launcher and the server need of each other, and what
//! is held back when one of them is too old ([`Mismatch`]).
//!
//! **The server too old for the launcher.** hydra-server 4.4.x advertises
//! the same base features as 5.x, but without the fixes 5.x needs (cloud
//! save uploads after the first fail with "snapshot is inconsistent",
//! download source deletes do nothing, unfinished emulation saves vanish,
//! souvenirs lack the shop and catalogue data and ignore `removeSouvenirs`).
//! From 5.0.2 the server advertises them all under one contract name,
//! [`LAUNCHER_5`]: no release has only some of them. Each row of
//! [`REQUIREMENTS`] names a base feature, the contract name it needs and
//! the first hydra-server release that advertises it, so a future contract
//! only adds rows.
//!
//! A base feature whose contract the server doesn't advertise is held back:
//! [`super::State::supports`] says no, so the router, every gate and the UI
//! treat it as not offered, and the UI says the server is too old for it
//! ([`Mismatch::ServerTooOld`]). The features that ride on one (the
//! per-shop cloud saves) are held back with it.
//!
//! **The launcher too old for the server.** `/capabilities` may carry
//! `"launcher": {"minimum", "recommended", "floor"}`: a launcher older than
//! `minimum` isn't served correctly, so every self-hosted feature is held
//! back ([`Mismatch::ClientTooOld`]; the router refuses, never falls back to
//! official Hydra); one older than `recommended` only gets a note
//! ([`Mismatch::ClientUpdateRecommended`]). No `launcher` object: no
//! requirement.
//!
//! Versions compare as `major.minor.patch` ([`parse_version`]); one that
//! doesn't parse is unknown and never warns or blocks.
//!
//! Without a server nothing is held back: official Hydra has them all.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use super::{cloud_saves, souvenirs};

pub const EMULATION_SAVES: &str = "emulation-saves";
pub const DOWNLOAD_SOURCES: &str = "download-sources";

/// Every fix 5.x needs: stable snapshot ids and the conflict check,
/// emulation save file names, download source deletes, and the souvenirs'
/// shop and catalogue data with `removeSouvenirs` on a reset.
pub const LAUNCHER_5: &str = "launcher-5";

/// One requirement: a base feature, the contract name it needs, and the
/// first hydra-server release that advertises that name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Requirement {
    pub feature: &'static str,
    pub contract: &'static str,
    pub server_version: &'static str,
}

const fn needs(
    feature: &'static str,
    contract: &'static str,
    server_version: &'static str,
) -> Requirement {
    Requirement {
        feature,
        contract,
        server_version,
    }
}

/// Each base feature, the contract name it needs, and the server release
/// that has it.
pub const REQUIREMENTS: &[Requirement] = &[
    needs(cloud_saves::V2, LAUNCHER_5, "5.0.2"),
    needs(EMULATION_SAVES, LAUNCHER_5, "5.0.2"),
    needs(DOWNLOAD_SOURCES, LAUNCHER_5, "5.0.2"),
    needs(souvenirs::FEATURE, LAUNCHER_5, "5.0.2"),
];

/// Features that ride on a base feature: held back with it.
pub const RIDERS: &[(&str, &str)] = &[
    (cloud_saves::V2_EPIC, cloud_saves::V2),
    (cloud_saves::V2_RECOMPILATION, cloud_saves::V2),
];

/// `major.minor.patch`, with an optional leading `v`; a pre-release or
/// build suffix (`-beta.1`, `+abc`) is ignored. Anything else is unknown
/// (`5.0` too).
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    let core = text.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.');
    let mut number = || -> Option<u64> {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let version = (number()?, number()?, number()?);
    parts.next().is_none().then_some(version)
}

/// How `a` compares to `b`; none when either is unknown.
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    Some(parse_version(a)?.cmp(&parse_version(b)?))
}

/// `version` is known to be older than `than`.
pub fn is_older(version: &str, than: &str) -> bool {
    compare_versions(version, than) == Some(Ordering::Less)
}

/// The version a build without the repository's `VERSION` file reports
/// (`hydra-core`'s build script): not a real release, so unknown here.
const UNVERSIONED_BUILD: &str = "0.0.0";

/// This launcher (`client`) is known to be older than `than`; a build
/// without a version ([`UNVERSIONED_BUILD`]) never is.
fn client_is_older(client: &str, than: &str) -> bool {
    parse_version(client) != parse_version(UNVERSIONED_BUILD) && is_older(client, than)
}

/// What a server asks of launchers (`/capabilities`' `launcher`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherRequirement {
    /// Older launchers aren't served correctly.
    pub minimum: Option<String>,
    /// Older launchers should update soon.
    pub recommended: Option<String>,
    /// The oldest launcher this server build serves correctly
    /// (informational).
    pub floor: Option<String>,
}

/// Something the launcher and the server don't agree on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mismatch {
    /// The server lacks the contract `features` need (in
    /// [`REQUIREMENTS`]' order); hydra-server `server_version_needed` or
    /// later has them. Those features stay off.
    ServerTooOld {
        features: Vec<String>,
        server_version_needed: String,
    },
    /// This launcher is older than the server's minimum: every self-hosted
    /// feature stays off.
    ClientTooOld { minimum: String },
    /// This launcher is older than the server recommends: nothing changes.
    ClientUpdateRecommended { recommended: String },
}

impl Mismatch {
    /// It holds features back (the status, the callout and the card say
    /// so); a recommendation only notes.
    pub fn is_blocking(&self) -> bool {
        !matches!(self, Mismatch::ClientUpdateRecommended { .. })
    }

    /// A short stable tag (kind and version), for "alerted already" keys.
    pub fn tag(&self) -> String {
        match self {
            Mismatch::ServerTooOld {
                server_version_needed,
                ..
            } => format!("server-too-old:{server_version_needed}"),
            Mismatch::ClientTooOld { minimum } => format!("client-too-old:{minimum}"),
            Mismatch::ClientUpdateRecommended { recommended } => {
                format!("client-update-recommended:{recommended}")
            }
        }
    }

    /// In English, for the log; `client` is this launcher's version.
    pub fn describe(&self, client: &str) -> String {
        match self {
            Mismatch::ServerTooOld {
                features,
                server_version_needed,
            } => format!(
                "the server is too old for {} (hydra-server {server_version_needed} or later has them): they stay off",
                features.join(", ")
            ),
            Mismatch::ClientTooOld { minimum } => format!(
                "this launcher ({client}) is older than the server's minimum {minimum}: every self-hosted feature stays off"
            ),
            Mismatch::ClientUpdateRecommended { recommended } => {
                format!("the server recommends launcher {recommended} or later (this is {client})")
            }
        }
    }
}

/// Everything the launcher at `client` and a server advertising
/// `advertised` with `launcher` don't agree on: the server too old first,
/// then the launcher.
pub fn mismatches(
    advertised: &BTreeSet<String>,
    launcher: Option<&LauncherRequirement>,
    client: &str,
) -> Vec<Mismatch> {
    let mut found = Vec::new();
    let features = outdated(advertised);
    if !features.is_empty() {
        found.push(Mismatch::ServerTooOld {
            features: features.iter().map(|f| f.to_string()).collect(),
            server_version_needed: server_version_needed(advertised)
                .unwrap_or_default()
                .to_string(),
        });
    }
    if let Some(minimum) = client_too_old(launcher, client) {
        found.push(Mismatch::ClientTooOld {
            minimum: minimum.to_string(),
        });
    } else if let Some(recommended) = launcher
        .and_then(|l| l.recommended.as_deref())
        .filter(|recommended| client_is_older(client, recommended))
    {
        found.push(Mismatch::ClientUpdateRecommended {
            recommended: recommended.to_string(),
        });
    }
    found
}

/// The server's minimum when the launcher at `client` is known to be older
/// than it.
pub fn client_too_old<'a>(
    launcher: Option<&'a LauncherRequirement>,
    client: &str,
) -> Option<&'a str> {
    launcher?
        .minimum
        .as_deref()
        .filter(|minimum| client_is_older(client, minimum))
}

/// The contract name `feature` needs (its base's, for a rider), if any.
pub fn required_name(feature: &str) -> Option<&'static str> {
    let base = RIDERS
        .iter()
        .find(|(rider, _)| *rider == feature)
        .map_or(feature, |(_, base)| *base);
    REQUIREMENTS
        .iter()
        .find(|row| row.feature == base)
        .map(|row| row.contract)
}

/// A server advertising `advertised` lacks the contract `feature` needs.
pub fn is_held_back(advertised: &BTreeSet<String>, feature: &str) -> bool {
    required_name(feature).is_some_and(|contract| !advertised.contains(contract))
}

/// One of the contract names (not a feature of its own).
pub fn is_fix_name(feature: &str) -> bool {
    REQUIREMENTS.iter().any(|row| row.contract == feature)
}

/// What the server offers for real: what it advertised, without the held
/// back features and without the contract names.
pub fn usable(advertised: &BTreeSet<String>) -> BTreeSet<String> {
    advertised
        .iter()
        .filter(|feature| !is_fix_name(feature) && !is_held_back(advertised, feature))
        .cloned()
        .collect()
}

/// The rows the server advertised the base of but not the contract.
fn missing_rows(advertised: &BTreeSet<String>) -> impl Iterator<Item = &'static Requirement> {
    REQUIREMENTS
        .iter()
        .filter(|row| advertised.contains(row.feature) && !advertised.contains(row.contract))
}

/// The base features the server advertised but that are held back, in
/// [`REQUIREMENTS`]' order (a rider isn't listed: its base is).
pub fn outdated(advertised: &BTreeSet<String>) -> Vec<&'static str> {
    missing_rows(advertised).map(|row| row.feature).collect()
}

/// The contract names missing for the [`outdated`] features (for the log).
pub fn missing(advertised: &BTreeSet<String>) -> Vec<&'static str> {
    missing_rows(advertised)
        .map(|row| row.contract)
        .fold(Vec::new(), |mut names, contract| {
            if !names.contains(&contract) {
                names.push(contract);
            }
            names
        })
}

/// The newest server release among the missing rows: the one to update to.
pub fn server_version_needed(advertised: &BTreeSet<String>) -> Option<&'static str> {
    missing_rows(advertised)
        .map(|row| row.server_version)
        .max_by(|a, b| compare_versions(a, b).unwrap_or(Ordering::Equal))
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
        features.push(LAUNCHER_5);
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
        assert_eq!(missing(&set(SERVER_4_4)), vec![LAUNCHER_5]);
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
    fn the_fix_name_offers_only_what_the_server_advertised() {
        // a server that turned cloud saves off still offers the rest
        let mut features = server_5_0_2();
        features.retain(|f| !f.starts_with("cloud-saves-v2"));
        let state = server_state(URL, &features);
        assert!(!state.supports("cloud-saves-v2"));
        assert!(!state.supports("cloud-saves-v2-epic"));
        assert!(state.supports("souvenirs"));
        assert!(state.supports("download-sources"));
        assert!(state.outdated_features().is_empty());
        // the fix name alone offers nothing
        let fixes_only = server_state(URL, &[LAUNCHER_5]);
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
        let status = |features: &[&str], state| {
            crate::self_hosted::state_after_probe(state, &mismatches(&set(features), None, "5.0.2"))
        };
        assert_eq!(
            status(SERVER_4_4, ServerState::Online),
            ServerState::Outdated
        );
        assert_eq!(
            status(&server_5_0_2(), ServerState::Online),
            ServerState::Online
        );
        // a failed probe is what it is
        assert_eq!(
            status(SERVER_4_4, ServerState::Offline),
            ServerState::Offline
        );
    }

    fn launcher(minimum: Option<&str>, recommended: Option<&str>) -> LauncherRequirement {
        LauncherRequirement {
            minimum: minimum.map(Into::into),
            recommended: recommended.map(Into::into),
            floor: Some("5.0.0".into()),
        }
    }

    #[test]
    fn versions_compare_as_semver() {
        assert_eq!(parse_version("5.0.2"), Some((5, 0, 2)));
        assert_eq!(parse_version("v5.10.0"), Some((5, 10, 0)));
        assert_eq!(parse_version(" 5.0.3-beta.1+abc "), Some((5, 0, 3)));
        for unknown in ["", "5.0", "5.0.2.1", "five", "5.x.1", "v", "5..1", "-1.0.0"] {
            assert_eq!(parse_version(unknown), None, "{unknown}");
        }
        assert!(is_older("4.4.1", "5.0.3"));
        assert!(is_older("5.9.9", "5.10.0"));
        assert!(!is_older("5.0.3", "5.0.3"));
        assert!(!is_older("5.0.3-dev", "5.0.3"));
        assert!(!is_older("unknown", "5.0.3"));
        assert!(!is_older("4.0.0", "later"));
    }

    #[test]
    fn the_server_too_old_names_the_newest_release_needed() {
        assert_eq!(server_version_needed(&set(SERVER_4_4)), Some("5.0.2"));
        assert_eq!(server_version_needed(&set(&server_5_0_2())), None);
        assert_eq!(
            mismatches(&set(SERVER_4_4), None, "5.0.2"),
            vec![Mismatch::ServerTooOld {
                features: vec![
                    "cloud-saves-v2".into(),
                    "emulation-saves".into(),
                    "download-sources".into(),
                    "souvenirs".into()
                ],
                server_version_needed: "5.0.2".into(),
            }]
        );
    }

    #[test]
    fn the_launcher_requirement_makes_its_mismatches() {
        let features = set(&server_5_0_2());
        let both = launcher(Some("5.0.3"), Some("5.1.0"));
        assert_eq!(
            mismatches(&features, Some(&both), "5.0.2"),
            vec![Mismatch::ClientTooOld {
                minimum: "5.0.3".into()
            }]
        );
        assert_eq!(
            mismatches(&features, Some(&both), "5.0.3"),
            vec![Mismatch::ClientUpdateRecommended {
                recommended: "5.1.0".into()
            }]
        );
        assert!(mismatches(&features, Some(&both), "5.1.0").is_empty());
        // no requirement, or unknown versions: nothing
        assert!(mismatches(&features, None, "1.0.0").is_empty());
        assert!(mismatches(&features, Some(&both), "dev").is_empty());
        // a build without a VERSION file reports 0.0.0: unknown too
        assert!(mismatches(&features, Some(&both), "0.0.0").is_empty());
        let unknown = launcher(Some("soon"), None);
        assert!(mismatches(&features, Some(&unknown), "1.0.0").is_empty());
        // both sides too old: both listed, the server first
        let found = mismatches(&set(SERVER_4_4), Some(&both), "4.4.1");
        assert_eq!(found.len(), 2);
        assert!(matches!(found[0], Mismatch::ServerTooOld { .. }));
        assert!(found[1].is_blocking());
        assert_eq!(
            crate::self_hosted::state_after_probe(ServerState::Online, &found),
            ServerState::ClientOutdated
        );
        // a recommendation alone changes nothing
        let note = mismatches(&features, Some(&both), "5.0.3");
        assert!(!note[0].is_blocking());
        assert_eq!(
            crate::self_hosted::state_after_probe(ServerState::Online, &note),
            ServerState::Online
        );
    }

    #[test]
    fn a_launcher_below_the_minimum_gets_nothing_from_the_server() {
        let mut state = server_state(URL, &server_5_0_2());
        if let Some(caps) = state.capabilities.as_mut() {
            caps.launcher = Some(launcher(Some("999.0.0"), None));
        }
        assert!(state.client_blocked());
        for feature in server_5_0_2() {
            assert!(!state.supports(feature), "{feature}");
        }
        assert!(state.usable_features().is_empty());
        for path in [
            "/profile/cloud-saves/prepare-snapshot",
            "/profile/hidden-games",
            "/profile/emulation-saves",
        ] {
            let routed = route(&state, path, None);
            assert!(matches!(routed, Route::Refused(_)), "{path}");
        }
        // forced to the server: refused too, never sent to official Hydra
        assert!(matches!(
            route(
                &state,
                "/profile/hidden-games",
                Some(crate::self_hosted::router::Target::SelfHosted)
            ),
            Route::Refused(_)
        ));
        // a minimum this launcher meets changes nothing
        if let Some(caps) = state.capabilities.as_mut() {
            caps.launcher = Some(launcher(Some("0.0.1"), None));
        }
        assert!(!state.client_blocked());
        assert!(state.supports("souvenirs"));
    }
}
