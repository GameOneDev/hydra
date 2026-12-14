//! Fork: the self-hosted server's status and connection-test sentences,
//! shared by the desktop settings category and the Big Picture tab (each
//! picks its own colors for the severity).

use gpui::SharedString;
use hydra_core::self_hosted::{ServerState, Status, probe::Probe};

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

/// What a connection test found, in a sentence.
pub fn test_line(probe: &Probe) -> (SharedString, Severity) {
    let (key, severity) = test_key(probe.state());
    let error = probe.error.clone().unwrap_or_default();
    let latency = probe.latency_ms.unwrap_or_default() as i64;
    (
        tr_with(
            key,
            &[
                ("error", error.as_str().into()),
                ("latency", latency.into()),
            ],
        ),
        severity,
    )
}

/// The online server's version, latency and feature count.
pub fn details(status: &Status) -> Vec<SharedString> {
    if status.state != ServerState::Online {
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
        assert_eq!(status_key(ServerState::Offline).1, Severity::Danger);
        assert_eq!(status_key(ServerState::Disabled).1, Severity::Muted);
        assert_eq!(test_key(ServerState::Checking).1, Severity::Danger);
        assert_eq!(test_key(ServerState::Online).1, Severity::Success);
    }
}
