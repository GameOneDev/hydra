//! Fork: what a self-hosted server adds to a profile official Hydra
//! returned (v4's user-profile context): the server's banner when official
//! has none, the same-server member mark, the achievement sum when official
//! gives none. Each read is server-only, authenticated, short, and skipped
//! without a server or signed out; the official request runs first,
//! unchanged.

use std::time::Duration;

use serde_json::Value;

use crate::api::{HydraApi, Options};
use crate::library_sync::encode_component;

/// The profile's mark: the user is on the viewer's server too.
pub const MEMBER: &str = "selfHostedMember";

fn options() -> Options {
    Options {
        needs_auth: true,
        timeout: Some(Duration::from_secs(5)),
    }
}

/// A server is set, has answered, and the viewer is signed in.
fn can_ask(api: &HydraApi) -> bool {
    super::is_enabled() && super::has_capabilities() && api.is_logged_in()
}

/// `user_id` is on the viewer's server (`GET /profile/members/{id}`).
pub fn is_member(api: &HydraApi, user_id: &str) -> bool {
    if !can_ask(api) || user_id.is_empty() {
        return false;
    }
    match api.get(
        &format!("/profile/members/{}", encode_component(user_id)),
        &[],
        options(),
    ) {
        Ok(body) => body.get("isMember").and_then(Value::as_bool) == Some(true),
        Err(error) => {
            log::warn!("self-hosted: couldn't ask about a member: {error}");
            false
        }
    }
}

/// `GET /users/{id}`'s profile with the server's banner and the member mark
/// (worker threads).
pub fn filled(api: &HydraApi, user_id: &str, mut profile: Value) -> Value {
    if !profile.is_object() || !super::is_enabled() {
        return profile;
    }
    super::banner::fill(api, user_id, &mut profile);
    if is_member(api, user_id) {
        profile[MEMBER] = Value::Bool(true);
    }
    profile
}

/// The signed-in user's details with the banner their profile (`filled`)
/// found on the server, when the details have none (official's
/// `/profile/me` doesn't know it).
pub fn with_banner_of(me: Option<Value>, profile: Option<&Value>) -> Option<Value> {
    let mut me = me?;
    let banner = |v: &Value| {
        v.get("backgroundImageUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    if banner(&me).is_none()
        && let Some(profile) = profile
        && profile.get("id").is_some()
        && profile.get("id") == me.get("id")
        && let Some(url) = banner(profile)
        && me.is_object()
    {
        me["backgroundImageUrl"] = Value::String(url);
    }
    Some(me)
}

/// The profile carries the member mark.
pub fn is_marked_member(profile: &Value) -> bool {
    profile.get(MEMBER).and_then(Value::as_bool) == Some(true)
}

/// `GET /users/{id}/stats` without an achievement sum gets the server's
/// (`GET /profile/stats/{id}`, with the same query; worker threads).
pub fn fill_stats(api: &HydraApi, user_id: &str, query: &[(&str, String)], stats: &mut Value) {
    let missing = stats
        .get("unlockedAchievementSum")
        .is_none_or(Value::is_null);
    if !missing || !stats.is_object() || !super::offers("achievements") || !api.is_logged_in() {
        return;
    }
    match api.get(
        &format!("/profile/stats/{}", encode_component(user_id)),
        query,
        options(),
    ) {
        Ok(body) => {
            if let Some(sum) = body.get("unlockedAchievementSum").filter(|v| v.is_number()) {
                stats["unlockedAchievementSum"] = sum.clone();
            }
        }
        Err(error) => log::warn!("self-hosted: couldn't read a profile's stats: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{State, test_server, with_test_state};
    use serde_json::json;

    fn server() -> (String, test_server::Log) {
        test_server::serve_requests(|request| match request.path.as_str() {
            "/profile/members/friend" => (200, r#"{"isMember":true}"#.into()),
            "/profile/members/stranger" => (200, r#"{"isMember":false}"#.into()),
            "/profile/banners/friend" => (
                200,
                r#"{"backgroundImageUrl":"https://cloud/b.png"}"#.into(),
            ),
            p if p.starts_with("/profile/stats/friend") => {
                (200, r#"{"unlockedAchievementSum":42}"#.into())
            }
            _ => (404, "{}".into()),
        })
    }

    #[test]
    fn a_profile_gets_the_servers_banner_and_member_mark() {
        let (base, log) = server();
        let api = HydraApi::for_tests(&base, "u1");
        let profile = || json!({"id": "x", "backgroundImageUrl": null});
        // no server: as official sent it, nothing asked
        let plain = with_test_state(State::default(), || filled(&api, "friend", profile()));
        assert_eq!(plain, profile());
        assert!(log.lock().unwrap().is_empty());

        with_test_state(test_server::server_state(&base, &["banners"]), || {
            let friend = filled(&api, "friend", profile());
            assert!(is_marked_member(&friend));
            assert_eq!(friend["backgroundImageUrl"], "https://cloud/b.png");
            let stranger = filled(&api, "stranger", profile());
            assert!(!is_marked_member(&stranger));
            assert!(stranger.get(MEMBER).is_none());
        });
        // signed out: nothing asked
        let before = log.lock().unwrap().len();
        let signed_out = HydraApi::for_tests(&base, "u1");
        signed_out.clear_session();
        with_test_state(test_server::server_state(&base, &["banners"]), || {
            filled(&signed_out, "friend", profile())
        });
        assert_eq!(log.lock().unwrap().len(), before);
    }

    #[test]
    fn the_own_details_take_the_banner_of_their_own_profile() {
        let me = json!({"id": "u1", "backgroundImageUrl": null});
        let own = json!({"id": "u1", "backgroundImageUrl": "https://cloud/b.png"});
        let other = json!({"id": "u2", "backgroundImageUrl": "https://cloud/o.png"});
        let with = |p: &Value| with_banner_of(Some(me.clone()), Some(p)).unwrap();
        assert_eq!(with(&own)["backgroundImageUrl"], "https://cloud/b.png");
        assert_eq!(with(&other)["backgroundImageUrl"], Value::Null);
        let official = json!({"id": "u1", "backgroundImageUrl": "https://official/b.png"});
        assert_eq!(
            with_banner_of(Some(official.clone()), Some(&own)).unwrap(),
            official
        );
        assert!(with_banner_of(None, Some(&own)).is_none());
    }

    #[test]
    fn the_stats_get_the_servers_sum_only_when_official_has_none() {
        let (base, log) = server();
        let api = HydraApi::for_tests(&base, "u1");
        let query = [
            ("shop", "steam".to_string()),
            ("shop", "launchbox".to_string()),
        ];
        with_test_state(test_server::server_state(&base, &["achievements"]), || {
            let mut official = json!({"unlockedAchievementSum": 7});
            fill_stats(&api, "friend", &query, &mut official);
            assert_eq!(official["unlockedAchievementSum"], 7);
            assert!(log.lock().unwrap().is_empty());

            let mut missing = json!({"libraryCount": 3});
            fill_stats(&api, "friend", &query, &mut missing);
            assert_eq!(missing["unlockedAchievementSum"], 42);
            assert_eq!(
                log.lock().unwrap()[0].path,
                "/profile/stats/friend?shop=steam&shop=launchbox"
            );
        });
        with_test_state(test_server::server_state(&base, &[]), || {
            let mut lacking = json!({"unlockedAchievementSum": null});
            fill_stats(&api, "friend", &query, &mut lacking);
            assert_eq!(lacking["unlockedAchievementSum"], Value::Null);
        });
        assert_eq!(log.lock().unwrap().len(), 1);
    }
}
