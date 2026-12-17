//! Pings a self-hosted server: `/health` for liveness, version and round
//! trip, `/capabilities` for the features the router gates on. Both are
//! unauthenticated and carry no user data. Never fails: every failure comes
//! back as a [`Probe`] with an `error`, for the status pill and the settings
//! page's connection test to show (v4: `probe-self-hosted-server.ts`).

use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use serde_json::Value;

use super::ServerState;
use super::compat::LauncherRequirement;

pub const HEALTH_PATH: &str = "/health";
pub const CAPABILITIES_PATH: &str = "/capabilities";
pub const HEALTHY_STATUS: &str = "ok";
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Sent on every probe: a server then knows this launcher reads the
/// `launcher` requirement itself, and keeps `/health`'s status `ok` (it
/// tells launchers that don't, and are too old, through the status).
pub const COMPAT_HEADER: &str = "X-Hydra-Compat";
pub const COMPAT_VERSION: &str = "1";

/// One probe's outcome.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    /// The host answered at all, whatever the status.
    pub reachable: bool,
    pub status_code: Option<u16>,
    pub latency_ms: Option<u64>,
    /// `/health`'s `name`, e.g. `hydra-server`.
    pub name: Option<String>,
    /// `/health`'s `status`, `ok` when healthy.
    pub status: Option<String>,
    pub version: Option<String>,
    pub features: Vec<String>,
    /// `/capabilities`' `launcher`: what the server asks of launchers.
    pub launcher: Option<LauncherRequirement>,
    /// A short reason the probe didn't succeed.
    pub error: Option<String>,
}

impl Probe {
    /// An URL there's no point sending a request to (`EMPTY_URL`,
    /// `INVALID_URL`).
    pub fn unprobable(error: &str) -> Probe {
        Probe {
            error: Some(error.into()),
            ..Probe::default()
        }
    }

    /// Offline when nothing answered, degraded when something did but not as
    /// a working server, else online.
    pub fn state(&self) -> ServerState {
        if !self.reachable {
            ServerState::Offline
        } else if self.error.is_none() {
            ServerState::Online
        } else {
            ServerState::Degraded
        }
    }
}

/// One endpoint's answer.
#[derive(Clone, Debug, Default)]
pub struct Endpoint {
    pub status_code: Option<u16>,
    pub latency_ms: Option<u64>,
    pub body: Value,
    pub error: Option<String>,
}

/// reqwest is built without a TLS provider: the app installs ring once
/// (hydra-store); this does the same for a client made before it, or in tests.
pub fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// A client for probes: no session, short timeout.
pub fn client() -> Client {
    ensure_crypto_provider();
    let mut headers = reqwest::header::HeaderMap::new();
    if let Ok(name) = reqwest::header::HeaderName::from_bytes(COMPAT_HEADER.as_bytes()) {
        headers.insert(
            name,
            reqwest::header::HeaderValue::from_static(COMPAT_VERSION),
        );
    }
    Client::builder()
        .timeout(TIMEOUT)
        .default_headers(headers)
        .user_agent(crate::api::HydraApi::user_agent())
        .build()
        .unwrap_or_else(|_| Client::new())
}

fn read(client: &Client, url: &str) -> Endpoint {
    let started = Instant::now();
    let elapsed = || started.elapsed().as_millis() as u64;
    match client.get(url).send() {
        Ok(response) => {
            let status = response.status().as_u16();
            let latency = elapsed();
            let body = response.json::<Value>().unwrap_or(Value::Null);
            Endpoint {
                status_code: Some(status),
                latency_ms: Some(latency),
                body,
                error: (!(200..300).contains(&status)).then(|| format!("HTTP {status}")),
            }
        }
        Err(error) => Endpoint {
            error: Some(if error.is_timeout() {
                "ETIMEDOUT".into()
            } else if error.is_connect() {
                "ECONNREFUSED".into()
            } else {
                "UNKNOWN_ERROR".into()
            }),
            ..Endpoint::default()
        },
    }
}

/// Probes `base` (normalized, valid), both endpoints at once.
pub fn probe(client: &Client, base: &str) -> Probe {
    let (health, capabilities) = std::thread::scope(|scope| {
        let capabilities = scope.spawn(|| read(client, &format!("{base}{CAPABILITIES_PATH}")));
        let health = read(client, &format!("{base}{HEALTH_PATH}"));
        (health, capabilities.join().unwrap_or_default())
    });
    summarize(&health, &capabilities)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `/capabilities`' `launcher` object; none when absent or not an object.
pub fn launcher_requirement(body: &Value) -> Option<LauncherRequirement> {
    let launcher = body.get("launcher").filter(|v| v.is_object())?;
    Some(LauncherRequirement {
        minimum: text(launcher, "minimum"),
        recommended: text(launcher, "recommended"),
        floor: text(launcher, "floor"),
    })
}

/// The probe from both endpoints' answers. `/health` is the liveness signal:
/// failing it, or reporting anything but `ok`, is a broken server. A healthy
/// server with unreadable capabilities is degraded too: its features stay
/// off, or as it last said (see `next_capabilities`).
pub fn summarize(health: &Endpoint, capabilities: &Endpoint) -> Probe {
    let status = text(&health.body, "status");
    let error = if health.status_code.is_none() {
        // nothing answered: the bare connection error
        health.error.clone()
    } else if let Some(error) = &health.error {
        Some(format!("{HEALTH_PATH}: {error}"))
    } else if status.is_none() {
        Some(format!("{HEALTH_PATH}: unexpected response"))
    } else if status.as_deref() != Some(HEALTHY_STATUS) {
        Some(format!(
            "{HEALTH_PATH}: {}",
            status.clone().unwrap_or_default()
        ))
    } else {
        capabilities
            .error
            .as_ref()
            .map(|error| format!("{CAPABILITIES_PATH}: {error}"))
    };
    let features = capabilities
        .body
        .get("features")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Probe {
        reachable: health.status_code.is_some(),
        status_code: health.status_code,
        latency_ms: health.latency_ms,
        name: text(&health.body, "name"),
        status,
        version: text(&health.body, "version"),
        features,
        launcher: launcher_requirement(&capabilities.body),
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(body: Value) -> Endpoint {
        Endpoint {
            status_code: Some(200),
            latency_ms: Some(12),
            body,
            error: None,
        }
    }

    fn failed(code: u16) -> Endpoint {
        Endpoint {
            status_code: Some(code),
            latency_ms: Some(5),
            body: Value::Null,
            error: Some(format!("HTTP {code}")),
        }
    }

    fn unreachable() -> Endpoint {
        Endpoint {
            error: Some("ECONNREFUSED".into()),
            ..Endpoint::default()
        }
    }

    fn healthy() -> Endpoint {
        ok(json!({ "name": "hydra-server", "status": "ok", "version": "5.0.1" }))
    }

    #[test]
    fn a_healthy_server_is_online_with_its_features() {
        let probe = summarize(
            &healthy(),
            &ok(json!({ "features": ["cloud-saves-v2", 3, "souvenirs"] })),
        );
        assert_eq!(probe.error, None);
        assert_eq!(probe.state(), ServerState::Online);
        assert_eq!(probe.features, vec!["cloud-saves-v2", "souvenirs"]);
        assert_eq!(probe.version.as_deref(), Some("5.0.1"));
        assert_eq!(probe.latency_ms, Some(12));
        assert_eq!(probe.launcher, None);
    }

    #[test]
    fn reads_the_launcher_requirement() {
        let probe = summarize(
            &healthy(),
            &ok(json!({
                "features": [],
                "launcher": { "minimum": "5.0.3", "floor": "5.0.0", "recommended": "" }
            })),
        );
        assert_eq!(
            probe.launcher,
            Some(LauncherRequirement {
                minimum: Some("5.0.3".into()),
                recommended: None,
                floor: Some("5.0.0".into()),
            })
        );
        // not an object: no requirement
        let probe = summarize(&healthy(), &ok(json!({ "launcher": "5.0.3" })));
        assert_eq!(probe.launcher, None);
    }

    #[test]
    fn nothing_answering_is_offline() {
        let probe = summarize(&unreachable(), &unreachable());
        assert_eq!(probe.state(), ServerState::Offline);
        assert_eq!(probe.error.as_deref(), Some("ECONNREFUSED"));
    }

    #[test]
    fn answers_that_arent_a_working_server_are_degraded() {
        let cases = [
            (failed(500), ok(json!({})), "/health: HTTP 500"),
            (
                ok(json!({ "hello": 1 })),
                ok(json!({})),
                "/health: unexpected response",
            ),
            (
                ok(json!({ "status": "migrating" })),
                ok(json!({})),
                "/health: migrating",
            ),
            (healthy(), failed(404), "/capabilities: HTTP 404"),
        ];
        for (health, capabilities, error) in cases {
            let probe = summarize(&health, &capabilities);
            assert_eq!(probe.state(), ServerState::Degraded, "{error}");
            assert_eq!(probe.error.as_deref(), Some(error));
        }
    }

    #[test]
    fn probes_a_real_listener() {
        let base = crate::self_hosted::test_server::serve(|path| match path {
            "/health" => (
                200,
                r#"{"name":"hydra-server","status":"ok","version":"5.0.1"}"#.into(),
            ),
            "/capabilities" => (200, r#"{"features":["emulation-saves"]}"#.into()),
            _ => (404, "{}".into()),
        });
        let probe = probe(&client(), &base);
        assert_eq!(probe.state(), ServerState::Online, "{probe:?}");
        assert_eq!(probe.features, vec!["emulation-saves"]);
    }
}
