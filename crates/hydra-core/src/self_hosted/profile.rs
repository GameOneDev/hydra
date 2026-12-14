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

/// A server is set and answering (after its first probe), and the viewer
/// is signed in. Worker threads only.
fn can_ask(api: &HydraApi) -> bool {
    if !super::is_enabled() || !api.is_logged_in() {
        return false;
    }
    super::wait_for_first_probe();
    super::has_capabilities() && super::status().error.is_none()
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
    if !super::is_enabled() {
        return Some(me);
    }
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
    if !missing || !stats.is_object() || !api.is_logged_in() {
        return;
    }
    if !super::offers_answering("achievements") {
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

/// A game of the server's recent achievements of a user.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentGame {
    pub shop: String,
    pub object_id: String,
    pub title: String,
    pub cover: Option<String>,
    pub unlocked_count: i64,
    /// (name, unlock time in ms), newest first.
    pub achievements: Vec<(String, i64)>,
}

/// The server's `{games: [...]}` answer, newest game first.
pub fn parse_recent(body: &Value) -> Option<Vec<RecentGame>> {
    let games = body.get("games")?.as_array()?;
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(
        games
            .iter()
            .filter_map(|game| {
                let shop = text(game, "shop");
                let object_id = text(game, "objectId");
                if shop.is_empty() || object_id.is_empty() {
                    return None;
                }
                let achievements = game
                    .get("achievements")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|a| {
                                let name = text(a, "name");
                                let time = a.get("unlockTime").and_then(Value::as_f64)?;
                                (!name.is_empty()).then_some((name, time as i64))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(RecentGame {
                    title: text(game, "title"),
                    cover: Some(text(game, "coverUrl")).filter(|c| !c.is_empty()),
                    unlocked_count: game
                        .get("unlockedCount")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    shop,
                    object_id,
                    achievements,
                })
            })
            .collect(),
    )
}

/// `user_id`'s recent achievements on the server
/// (`GET /profile/achievements/{id}`), for a profile without a
/// subscription; `None` without the feature or when the read failed.
/// Worker threads.
pub fn recent_achievements(api: &HydraApi, user_id: &str) -> Option<Vec<RecentGame>> {
    if user_id.is_empty() || !api.is_logged_in() || !super::offers_answering("achievements") {
        return None;
    }
    let path = format!("/profile/achievements/{}", encode_component(user_id));
    match api.get(&path, &[], options()) {
        Ok(body) => parse_recent(&body),
        Err(error) => {
            log::warn!("self-hosted: couldn't read a profile's recent achievements: {error}");
            None
        }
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
        // no server: the details as they are
        with_test_state(State::default(), || {
            assert_eq!(with(&own)["backgroundImageUrl"], Value::Null);
        });
        let server = test_server::server_state("https://cloud.example.com", &[]);
        with_test_state(server, || {
            assert_eq!(with(&own)["backgroundImageUrl"], "https://cloud/b.png");
            assert_eq!(with(&other)["backgroundImageUrl"], Value::Null);
            let official = json!({"id": "u1", "backgroundImageUrl": "https://official/b.png"});
            assert_eq!(
                with_banner_of(Some(official.clone()), Some(&own)).unwrap(),
                official
            );
            assert!(with_banner_of(None, Some(&own)).is_none());
        });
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

    #[test]
    fn the_servers_recent_achievements_are_read_with_their_shape() {
        assert_eq!(parse_recent(&Value::Null), None);
        let body = json!({"games": [
            {"shop": "steam", "objectId": "620", "title": "Portal 2", "coverUrl": "https://c/620.jpg",
             "unlockedCount": 12, "achievements": [{"name": "ACH_A", "unlockTime": 200}, {"name": "", "unlockTime": 1}]},
            {"shop": null, "objectId": "x", "achievements": []},
        ]});
        let games = parse_recent(&body).unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unlocked_count, 12);
        assert_eq!(games[0].cover.as_deref(), Some("https://c/620.jpg"));
        assert_eq!(games[0].achievements, vec![("ACH_A".to_string(), 200)]);

        let (base, log) = test_server::serve_requests(move |_| (200, body.to_string()));
        let api = HydraApi::for_tests(&base, "u1");
        with_test_state(State::default(), || {
            assert_eq!(recent_achievements(&api, "friend"), None);
        });
        with_test_state(test_server::server_state(&base, &["achievements"]), || {
            assert_eq!(recent_achievements(&api, "friend").unwrap().len(), 1);
        });
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].path, "/profile/achievements/friend");
    }
}
