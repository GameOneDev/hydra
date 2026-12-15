//! Fork: the self-hosted server's status and connection-test sentences,
//! shared by the desktop settings category and the Big Picture tab (each
//! picks its own colors for the severity).

use std::collections::BTreeSet;

use gpui::SharedString;
use hydra_core::self_hosted::{ServerState, Status, compat, probe::Probe};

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

/// A connection test's key and severity, and the features the server
/// answered as too old for ([`compat::outdated`]): a working server that is
/// too old for some is a warning.
pub fn test_outcome(probe: &Probe) -> (&'static str, Severity, Vec<&'static str>) {
    let (key, severity) = test_key(probe.state());
    let advertised: BTreeSet<String> = probe.features.iter().cloned().collect();
    let outdated = match probe.state() {
        ServerState::Online => compat::outdated(&advertised),
        _ => Vec::new(),
    };
    if outdated.is_empty() {
        (key, severity, outdated)
    } else {
        (key, Severity::Warning, outdated)
    }
}

/// What a connection test found, in a sentence (with what the server is
/// too old for, as the status says once it is saved).
pub fn test_line(probe: &Probe) -> (SharedString, Severity) {
    let (key, severity, outdated) = test_outcome(probe);
    let error = probe.error.clone().unwrap_or_default();
    let latency = probe.latency_ms.unwrap_or_default() as i64;
    let line = tr_with(
        key,
        &[
            ("error", error.as_str().into()),
            ("latency", latency.into()),
        ],
    );
    match outdated_sentence(&outdated) {
        Some(outdated) => (format!("{line}. {outdated}").into(), severity),
        None => (line, severity),
    }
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

/// What an outdated server is too old for, and the release to update to;
/// none when it isn't.
pub fn outdated_line(status: &Status) -> Option<SharedString> {
    outdated_sentence(&status.outdated)
}

/// "This server is too old for: …" for `features`; none when empty.
fn outdated_sentence(features: &[impl AsRef<str>]) -> Option<SharedString> {
    if features.is_empty() {
        return None;
    }
    let names: Vec<String> = features
        .iter()
        .map(|feature| match feature_key(feature.as_ref()) {
            Some(key) => tr(key).to_string(),
            None => feature.as_ref().to_string(),
        })
        .collect();
    Some(tr_with(
        "settings.self_hosted_outdated",
        &[
            ("features", names.join(", ").as_str().into()),
            ("version", compat::MINIMUM_VERSION.into()),
        ],
    ))
}

/// The online server's version, latency and feature count (the features it
/// is too old for not counted).
pub fn details(status: &Status) -> Vec<SharedString> {
    if !matches!(status.state, ServerState::Online | ServerState::Outdated) {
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
                vec!["cloud-saves-v2", "download-sources"]
            )
        );
        // with the fixes: a plain success
        let new = answered(&[
            "cloud-saves-v2",
            compat::V2_STABLE_IDS,
            "download-sources",
            compat::DOWNLOAD_SOURCES_DELETES,
        ]);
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
    fn every_feature_a_server_can_be_too_old_for_has_a_name() {
        for (feature, _) in compat::REQUIREMENTS {
            assert!(feature_key(feature).is_some(), "{feature}");
        }
        assert_eq!(feature_key("hidden-games"), None);
        // nothing outdated: no line
        assert_eq!(outdated_line(&Status::disabled()), None);
    }
}
