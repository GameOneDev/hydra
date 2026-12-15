//! Fork: the self-hosted server's status and connection-test sentences,
//! shared by the desktop settings category and the Big Picture tab (each
//! picks its own colors for the severity), and the version mismatch
//! sentences the title bar's pill, its callout and Big Picture's card use.

use std::collections::BTreeSet;

use gpui::SharedString;
use hydra_core::self_hosted::{Mismatch, ServerState, Status, compat, probe::Probe};

use crate::app::{tr, tr_count, tr_with};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Muted,
    Success,
    Warning,
    Danger,
}

/// The translation key and severity of a server state (`error` filled in
/// by the caller's `{{error}}`).
pub fn status_key(state: ServerState) -> (&'static str, Severity) {
    match state {
        ServerState::Disabled => ("settings.self_hosted_status_disabled", Severity::Muted),
        ServerState::Checking => ("settings.self_hosted_status_checking", Severity::Muted),
        ServerState::Online => ("settings.self_hosted_status_online", Severity::Success),
        ServerState::Outdated => ("settings.self_hosted_status_outdated", Severity::Warning),
        ServerState::ClientOutdated => (
            "settings.self_hosted_status_client_outdated",
            Severity::Warning,
        ),
        ServerState::Degraded => ("settings.self_hosted_status_degraded", Severity::Warning),
        ServerState::Offline => ("settings.self_hosted_status_offline", Severity::Danger),
    }
}

/// The status line the monitor's last probe calls for.
pub fn status_line(status: &Status) -> (SharedString, Severity) {
    let (key, severity) = status_key(status.state);
    let error = status.error.clone().unwrap_or_default();
    (tr_with(key, &[("error", error.as_str().into())]), severity)
}

/// The translation key and severity of a connection test's answer.
pub fn test_key(state: ServerState) -> (&'static str, Severity) {
    match state {
        ServerState::Online => ("settings.self_hosted_test_success", Severity::Success),
        ServerState::Degraded => ("settings.self_hosted_test_degraded", Severity::Warning),
        _ => ("settings.self_hosted_test_unreachable", Severity::Danger),
    }
}

/// A connection test's key and severity, and what this launcher and the
/// server answered don't agree on ([`compat::mismatches`]): a working
/// server with a mismatch that holds features back is a warning.
pub fn test_outcome(probe: &Probe) -> (&'static str, Severity, Vec<Mismatch>) {
    test_outcome_at(probe, hydra_core::config::app_version())
}

fn test_outcome_at(probe: &Probe, client: &str) -> (&'static str, Severity, Vec<Mismatch>) {
    let (key, severity) = test_key(probe.state());
    let advertised: BTreeSet<String> = probe.features.iter().cloned().collect();
    let mismatches = match probe.state() {
        ServerState::Online => compat::mismatches(&advertised, probe.launcher.as_ref(), client),
        _ => Vec::new(),
    };
    if mismatches.iter().any(Mismatch::is_blocking) {
        (key, Severity::Warning, mismatches)
    } else {
        (key, severity, mismatches)
    }
}

/// What a connection test found, in a sentence (with the mismatches, as
/// the status says once it is saved).
pub fn test_line(probe: &Probe) -> (SharedString, Severity) {
    let (key, severity, mismatches) = test_outcome(probe);
    let error = probe.error.clone().unwrap_or_default();
    let latency = probe.latency_ms.unwrap_or_default() as i64;
    let line = tr_with(
        key,
        &[
            ("error", error.as_str().into()),
            ("latency", latency.into()),
        ],
    );
    let mut text = line.to_string();
    for (sentence, _) in mismatches.iter().map(mismatch_line) {
        append_sentence(&mut text, &sentence);
    }
    (text.into(), severity)
}

/// Appends `sentence` to `text`, closing `text` with a period first when it
/// doesn't end a sentence already.
fn append_sentence(text: &mut String, sentence: &str) {
    let trimmed = text.trim_end().len();
    text.truncate(trimmed);
    if !text.is_empty() {
        if !text.ends_with(['.', '!', '?', '…']) {
            text.push('.');
        }
        text.push(' ');
    }
    text.push_str(sentence);
}

/// The translation key of a feature's name, for the features a server can
/// be too old for ([`compat::REQUIREMENTS`]).
pub fn feature_key(feature: &str) -> Option<&'static str> {
    Some(match feature {
        hydra_core::self_hosted::cloud_saves::V2 => "settings.self_hosted_feature_cloud_saves",
        compat::EMULATION_SAVES => "settings.self_hosted_feature_emulation_saves",
        compat::DOWNLOAD_SOURCES => "settings.self_hosted_feature_download_sources",
        hydra_core::self_hosted::souvenirs::FEATURE => "settings.self_hosted_feature_souvenirs",
        _ => return None,
    })
}

/// The status shows a mismatch that holds features back: the pill's strong
/// look and the callout.
pub fn is_alert_state(state: ServerState) -> bool {
    matches!(state, ServerState::Outdated | ServerState::ClientOutdated)
}

/// One mismatch in a sentence, and how strongly to show it: what the
/// server is too old for and the release to update to, the Hydra release
/// the server needs, or the one it recommends.
pub fn mismatch_line(mismatch: &Mismatch) -> (SharedString, Severity) {
    let current = hydra_core::config::app_version();
    match mismatch {
        Mismatch::ServerTooOld {
            features,
            server_version_needed,
        } => {
            let names: Vec<String> = features
                .iter()
                .map(|feature| match feature_key(feature) {
                    Some(key) => tr(key).to_string(),
                    None => feature.clone(),
                })
                .collect();
            (
                tr_with(
                    "settings.self_hosted_outdated",
                    &[
                        ("features", names.join(", ").as_str().into()),
                        ("version", server_version_needed.as_str().into()),
                    ],
                ),
                Severity::Warning,
            )
        }
        Mismatch::ClientTooOld { minimum } => (
            tr_with(
                "settings.self_hosted_client_outdated",
                &[
                    ("minimum", minimum.as_str().into()),
                    ("current", current.into()),
                ],
            ),
            Severity::Warning,
        ),
        Mismatch::ClientUpdateRecommended { recommended } => (
            tr_with(
                "settings.self_hosted_client_update_recommended",
                &[
                    ("recommended", recommended.as_str().into()),
                    ("current", current.into()),
                ],
            ),
            Severity::Muted,
        ),
    }
}

/// One line per mismatch the status carries (settings, the pill's
/// tooltip).
pub fn mismatch_lines(status: &Status) -> Vec<(SharedString, Severity)> {
    status.mismatches.iter().map(mismatch_line).collect()
}

/// A title and a body for each mismatch that holds features back, for the
/// callout (`short`: Big Picture's card, one short sentence each).
pub fn alert_sections(status: &Status, short: bool) -> Vec<(SharedString, SharedString)> {
    status
        .mismatches
        .iter()
        .filter_map(|mismatch| match mismatch {
            Mismatch::ServerTooOld {
                server_version_needed,
                ..
            } => {
                let body = if short {
                    tr_with(
                        "settings.self_hosted_outdated_toast",
                        &[("version", server_version_needed.as_str().into())],
                    )
                } else {
                    format!(
                        "{} {}",
                        mismatch_line(mismatch).0,
                        tr("settings.self_hosted_outdated_off")
                    )
                    .into()
                };
                Some((tr("settings.self_hosted_outdated_title"), body))
            }
            Mismatch::ClientTooOld { minimum } => {
                let body = if short {
                    tr_with(
                        "settings.self_hosted_client_outdated_toast",
                        &[("minimum", minimum.as_str().into())],
                    )
                } else {
                    mismatch_line(mismatch).0
                };
                Some((tr("settings.self_hosted_client_outdated_title"), body))
            }
            Mismatch::ClientUpdateRecommended { .. } => None,
        })
        .collect()
}

/// This launcher is too old for the server: the callout's and the card's
/// first button updates Hydra.
pub fn client_too_old(status: &Status) -> bool {
    status
        .mismatches
        .iter()
        .any(|m| matches!(m, Mismatch::ClientTooOld { .. }))
}

/// The online server's version, latency and feature count (the features it
/// is too old for not counted).
pub fn details(status: &Status) -> Vec<SharedString> {
    if !matches!(
        status.state,
        ServerState::Online | ServerState::Outdated | ServerState::ClientOutdated
    ) {
        return Vec::new();
    }
    vec![
        status
            .version
            .as_deref()
            .map(|v| {
                tr_with(
                    "settings.self_hosted_server_version",
                    &[("version", v.into())],
                )
            })
            .unwrap_or_else(|| tr("settings.self_hosted_version_unknown")),
        tr_with(
            "settings.self_hosted_latency",
            &[(
                "latency",
                (status.latency_ms.unwrap_or_default() as i64).into(),
            )],
        ),
        tr_count(
            "settings.self_hosted_features_available",
            status.features.len() as f64,
            &[],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_join_with_one_period() {
        let mut text = "Connected in 12 ms".to_string();
        append_sentence(&mut text, "Too old.");
        append_sentence(&mut text, "Update Hydra.");
        assert_eq!(text, "Connected in 12 ms. Too old. Update Hydra.");
        let mut text = String::new();
        append_sentence(&mut text, "Alone.");
        assert_eq!(text, "Alone.");
    }

    #[test]
    fn every_state_has_its_sentence_and_severity() {
        assert_eq!(
            status_key(ServerState::Checking),
            ("settings.self_hosted_status_checking", Severity::Muted)
        );
        assert_eq!(status_key(ServerState::Online).1, Severity::Success);
        assert_eq!(status_key(ServerState::Degraded).1, Severity::Warning);
        assert_eq!(
            status_key(ServerState::Outdated),
            ("settings.self_hosted_status_outdated", Severity::Warning)
        );
        assert_eq!(
            status_key(ServerState::ClientOutdated),
            (
                "settings.self_hosted_status_client_outdated",
                Severity::Warning
            )
        );
        assert_eq!(status_key(ServerState::Offline).1, Severity::Danger);
        assert_eq!(status_key(ServerState::Disabled).1, Severity::Muted);
        assert_eq!(test_key(ServerState::Checking).1, Severity::Danger);
        assert_eq!(test_key(ServerState::Online).1, Severity::Success);
    }

    fn answered(features: &[&str]) -> Probe {
        Probe {
            reachable: true,
            latency_ms: Some(12),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Probe::default()
        }
    }

    #[test]
    fn a_test_of_a_server_too_old_for_some_features_is_a_warning() {
        // 4.4-style: the base features without their fixes
        let old = answered(&["cloud-saves-v2", "download-sources", "achievements"]);
        assert_eq!(
            test_outcome(&old),
            (
                "settings.self_hosted_test_success",
                Severity::Warning,
                vec![Mismatch::ServerTooOld {
                    features: vec!["cloud-saves-v2".into(), "download-sources".into()],
                    server_version_needed: "5.0.2".into(),
                }]
            )
        );
        // with the fixes: a plain success
        let new = answered(&["cloud-saves-v2", "download-sources", compat::LAUNCHER_5]);
        assert_eq!(
            test_outcome(&new),
            (
                "settings.self_hosted_test_success",
                Severity::Success,
                vec![]
            )
        );
        // a server that didn't answer as one isn't called outdated
        let broken = Probe {
            error: Some("HTTP_500".into()),
            ..old
        };
        assert_eq!(test_outcome(&broken).1, Severity::Warning);
        assert!(test_outcome(&broken).2.is_empty());
    }

    #[test]
    fn a_test_of_a_server_that_needs_a_newer_launcher_is_a_warning() {
        let mut probe = answered(&["achievements"]);
        probe.launcher = Some(compat::LauncherRequirement {
            minimum: Some("5.0.3".into()),
            recommended: Some("5.1.0".into()),
            floor: None,
        });
        let (_, severity, found) = test_outcome_at(&probe, "5.0.2");
        assert_eq!(severity, Severity::Warning);
        assert_eq!(
            found,
            vec![Mismatch::ClientTooOld {
                minimum: "5.0.3".into()
            }]
        );
        // only a recommendation: still a success
        let (_, severity, found) = test_outcome_at(&probe, "5.0.4");
        assert_eq!(severity, Severity::Success);
        assert!(!found[0].is_blocking());
        // an unknown version: nothing
        assert!(test_outcome_at(&probe, "dev").2.is_empty());
    }

    #[test]
    fn every_feature_a_server_can_be_too_old_for_has_a_name() {
        for row in compat::REQUIREMENTS {
            assert!(feature_key(row.feature).is_some(), "{}", row.feature);
        }
        assert_eq!(feature_key("hidden-games"), None);
        // nothing outdated: no line
        assert!(mismatch_lines(&Status::disabled()).is_empty());
        assert!(!is_alert_state(ServerState::Online));
        assert!(is_alert_state(ServerState::ClientOutdated));
    }
}
