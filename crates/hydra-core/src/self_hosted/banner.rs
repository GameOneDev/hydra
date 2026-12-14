//! Fork: the profile banner on a self-hosted server (capability `banners`),
//! as v4 did. Official Hydra stores a banner only for subscribers; for
//! everyone else with a server the banner goes there:
//!
//! - the upload asks the server for its upload URL (the same request,
//!   `POST /presigned-urls/background-image`, sent there instead);
//! - official's `PATCH /profile` never carries the server's URL: the banner
//!   is left out, and when nothing else is left the PATCH isn't sent;
//! - a removal also deletes the server's copy (`DELETE /profile/banner`);
//! - a profile without an official banner shows the server's
//!   (`GET /profile/banners/{id}`, [`fallback`]).
//!
//! A real subscriber keeps official's banner.

use std::time::Duration;

use serde_json::{Map, Value};

use super::router::{Target, with_target};
use crate::api::{ApiError, HydraApi, Options};

pub const FEATURE: &str = "banners";
const FIELD: &str = "backgroundImageUrl";

/// The banner button opens: official's banner, or the server's.
pub fn can_edit(real_subscription: bool, subscription: bool) -> bool {
    real_subscription || (subscription && super::offers(FEATURE))
}

/// A new banner goes to the server (no real subscription, a server
/// offering banners).
pub fn upload_to_server(api: &HydraApi) -> bool {
    super::offers(FEATURE) && !crate::subscription::has_real_active_subscription(api.db())
}

/// Runs the upload against the server when `to_server`.
pub fn upload<T>(to_server: bool, upload: impl FnOnce() -> T) -> T {
    if to_server {
        with_target(Target::SelfHosted, upload)
    } else {
        upload()
    }
}

/// `PATCH /profile` without the server's banner (`server_banner`, when the
/// banner went there): skipped when nothing else is left, and the answer
/// carries the server's URL so the page shows it.
pub fn patch_profile(
    api: &HydraApi,
    mut payload: Map<String, Value>,
    server_banner: Option<String>,
) -> Result<Value, ApiError> {
    let Some(url) = server_banner else {
        return api.patch("/profile", &Value::Object(payload), Options::default());
    };
    payload.remove(FIELD);
    let mut answer = if payload.is_empty() {
        Value::Object(Map::new())
    } else {
        api.patch("/profile", &Value::Object(payload), Options::default())?
    };
    if let Some(fields) = answer.as_object_mut() {
        fields.insert(FIELD.into(), Value::String(url));
    }
    Ok(answer)
}

/// A removed banner goes from the server too (whichever had it; the
/// answer doesn't matter).
pub fn mirror_removal(api: &HydraApi) {
    if !super::offers(FEATURE) {
        return;
    }
    let options = Options {
        needs_auth: true,
        timeout: Some(Duration::from_secs(5)),
    };
    if let Err(error) = api.delete("/profile/banner", options) {
        log::warn!("self-hosted: couldn't remove the banner from the server: {error}");
    }
}

/// `user_id`'s banner on the server.
pub fn fallback(api: &HydraApi, user_id: &str) -> Option<String> {
    if !super::offers(FEATURE) || !api.is_logged_in() || user_id.is_empty() {
        return None;
    }
    let options = Options {
        needs_auth: true,
        timeout: Some(Duration::from_secs(5)),
    };
    let path = format!(
        "/profile/banners/{}",
        crate::library_sync::encode_component(user_id)
    );
    match api.get(&path, &[], options) {
        Ok(body) => body
            .get(FIELD)
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(str::to_string),
        Err(error) => {
            log::warn!("self-hosted: couldn't read a profile's banner: {error}");
            None
        }
    }
}

/// A profile without an official banner gets the server's.
pub fn fill(api: &HydraApi, user_id: &str, profile: &mut Value) {
    let empty = profile
        .get(FIELD)
        .and_then(Value::as_str)
        .is_none_or(str::is_empty);
    if !empty || !profile.is_object() {
        return;
    }
    if let Some(url) = fallback(api, user_id) {
        profile[FIELD] = Value::String(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{State, test_server, with_test_state};
    use serde_json::json;

    #[test]
    fn the_button_opens_for_official_or_a_server_with_banners() {
        with_test_state(State::default(), || {
            assert!(can_edit(true, true));
            assert!(!can_edit(false, true));
        });
        let url = "https://cloud.example.com";
        with_test_state(test_server::server_state(url, &[FEATURE]), || {
            assert!(can_edit(false, true));
            assert!(!can_edit(false, false));
        });
        with_test_state(test_server::server_state(url, &[]), || {
            assert!(!can_edit(false, true));
        });
    }

    #[test]
    fn officials_patch_never_carries_the_servers_banner() {
        let (base, log) = test_server::serve_requests(|_| (200, r#"{"displayName":"me"}"#.into()));
        let api = HydraApi::for_tests(&base, "u1");
        let server = Some("https://cloud/images/banner.png".to_string());
        let banner = |extra: &[(&str, Value)]| {
            let mut payload = Map::new();
            payload.insert(FIELD.into(), json!("https://cloud/images/banner.png"));
            for (k, v) in extra {
                payload.insert(k.to_string(), v.clone());
            }
            payload
        };
        with_test_state(State::default(), || {
            // the banner alone: no PATCH, the page gets the server's URL
            let answer = patch_profile(&api, banner(&[]), server.clone()).unwrap();
            assert_eq!(answer, json!({FIELD: "https://cloud/images/banner.png"}));
            assert!(log.lock().unwrap().is_empty());
            // with other fields: those alone
            let answer = patch_profile(
                &api,
                banner(&[("displayName", json!("me"))]),
                server.clone(),
            )
            .unwrap();
            assert_eq!(answer[FIELD], "https://cloud/images/banner.png");
            let sent = log.lock().unwrap().clone();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].method, "PATCH");
            assert_eq!(sent[0].body, json!({"displayName": "me"}));
            // an official banner: as v5 sends it
            patch_profile(&api, banner(&[]), None).unwrap();
            assert_eq!(
                log.lock().unwrap()[1].body[FIELD],
                "https://cloud/images/banner.png"
            );
        });
    }

    #[test]
    fn a_removal_reaches_the_server_and_the_fallback_fills_only_an_empty_banner() {
        let (base, log) = test_server::serve_requests(|request| match request.path.as_str() {
            "/profile/banners/friend" => (
                200,
                r#"{"backgroundImageUrl":"https://cloud/b.png"}"#.into(),
            ),
            _ => (200, "{}".into()),
        });
        let api = HydraApi::for_tests(&base, "u1");
        // no server: nothing
        with_test_state(State::default(), || {
            mirror_removal(&api);
            let mut profile = json!({FIELD: null});
            fill(&api, "friend", &mut profile);
            assert_eq!(profile[FIELD], Value::Null);
        });
        assert!(log.lock().unwrap().is_empty());
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            mirror_removal(&api);
            let mut empty = json!({FIELD: null});
            fill(&api, "friend", &mut empty);
            assert_eq!(empty[FIELD], "https://cloud/b.png");
            let mut official = json!({FIELD: "https://official/b.png"});
            fill(&api, "friend", &mut official);
            assert_eq!(official[FIELD], "https://official/b.png");
        });
        let sent: Vec<(String, String)> = log
            .lock()
            .unwrap()
            .iter()
            .map(|r| (r.method.clone(), r.path.clone()))
            .collect();
        assert_eq!(
            sent,
            [
                ("DELETE".to_string(), "/profile/banner".to_string()),
                ("GET".to_string(), "/profile/banners/friend".to_string()),
            ]
        );
    }
}
