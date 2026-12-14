//! Which host answers a request: official Hydra, or the self-hosted server.
//!
//! Accounts, friends, the catalogue and everything else stay on official
//! Hydra. Only the storage features a Hydra Cloud subscription pays for go to
//! the server, matched by exact path shape (never a broad prefix such as
//! `/profile/games` or `/presigned-urls`: save stats, screenshots, hide and
//! conceal live there, and they belong to official Hydra). The server is
//! called with the official access token; it checks the token against
//! official Hydra to identify the user.
//!
//! [`route`] is pure: it takes a [`State`] snapshot, so the tests run in
//! parallel without sharing the process-wide one.

use std::cell::Cell;

use super::State;

/// A host a caller can force for one call ([`with_target`]): the dual writes
/// and the fallbacks that need the other host than the table's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Official,
    SelfHosted,
}

/// Where one request goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Official,
    /// The server's base URL.
    SelfHosted(String),
    /// Not sent: no server for a request only a server can answer, or a
    /// server that doesn't offer the feature (fails closed: a self-hosted
    /// user's saves never reach official Hydra, and a feature the server
    /// lacks stays off instead of breaking halfway).
    Refused(String),
}

impl Route {
    /// A 401 signs the user out only when official Hydra said it: the
    /// server's 401 says nothing about the official session.
    pub fn signs_out_on_401(&self) -> bool {
        matches!(self, Route::Official)
    }
}

/// What a matched request needs from the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    /// Goes to the server when one is configured, and only if it advertises
    /// the feature (`None`: every server version has it).
    Feature(Option<&'static str>),
    /// Like `Feature`, but official Hydra has no such path: without a server
    /// it's refused rather than sent there.
    ServerOnly(&'static str),
    /// The server when it advertises the feature, else official Hydra (which
    /// serves it to real subscribers).
    Optional(&'static str),
    /// The profile background upload: official Hydra for a real subscriber,
    /// else the server when it stores banners.
    BackgroundImage,
}

/// The path without its query.
fn bare(path: &str) -> &str {
    path.split(['?', '#']).next().unwrap_or_default()
}

/// The path's segments after the leading slash.
fn segments(path: &str) -> Vec<&str> {
    bare(path).trim_start_matches('/').split('/').collect()
}

/// `path` is `prefix` or below it (by segment: `/profile/banner` isn't
/// `/profile/banners`).
fn under(path: &str, prefix: &str) -> bool {
    let path = bare(path);
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The table: which requests belong to the server, and what they need.
/// `own_user`: the signed-in user's id (their own souvenirs live on the
/// server; others' are read from official Hydra until the profile fallback
/// knows where each profile's live).
fn rule(method: &str, path: &str, own_user: Option<&str>) -> Option<Need> {
    let method = method.to_ascii_lowercase();
    let seg = segments(path);
    let p = bare(path);
    // /profile/games/{shop}/{objectId}/artwork[/...]
    if seg.len() >= 5 && seg[0] == "profile" && seg[1] == "games" && seg[4] == "artwork" {
        return Some(Need::Feature(Some("custom-artwork")));
    }
    let need = if under(p, "/profile/cloud-saves") {
        Need::Feature(Some("cloud-saves-v2"))
    } else if under(p, "/profile/emulation-saves") {
        Need::Feature(Some("emulation-saves"))
    } else if under(p, "/profile/download-sources") {
        Need::Feature(Some("download-sources"))
    } else if p == "/profile/games/artwork" {
        Need::Feature(Some("custom-artwork"))
    } else if p == "/profile/banner" || under(p, "/profile/banners") {
        Need::Feature(Some("banners"))
    } else if under(p, "/profile/hidden-games") {
        Need::Feature(Some("hidden-games"))
    } else if under(p, "/profile/playtime") {
        Need::Feature(Some("playtime"))
    } else if under(p, "/profile/stats") {
        Need::Feature(Some("achievements"))
    } else if under(p, "/profile/members") {
        Need::Feature(None)
    } else if under(p, "/profile/game-links") {
        Need::Feature(Some("achievements-combined"))
    } else if under(p, "/profile/hd-screenshots") {
        Need::ServerOnly("screenshots-hd")
    } else if p == "/presigned-urls/background-image" && method == "post" {
        Need::BackgroundImage
    } else if is_souvenir(p, &seg, own_user) {
        Need::Optional("souvenirs")
    } else {
        return None;
    };
    Some(need)
}

/// The souvenir requests: the capture's upload, the own souvenirs and their
/// visibility, and the user's own souvenir and achievement lists (another
/// profile's are read from official Hydra).
fn is_souvenir(p: &str, seg: &[&str], own_user: Option<&str>) -> bool {
    let own_list = seg.len() >= 3
        && seg[0] == "users"
        && own_user.is_some_and(|me| me == seg[1])
        && (seg[2] == "souvenirs"
            || (seg.len() == 4 && seg[2] == "games" && seg[3] == "achievements"));
    own_list
        || p == "/presigned-urls/achievement-image"
        || p == "/profile/souvenirs-visibility"
        || under(p, "/profile/souvenirs")
}

/// Whether the table sends this request to the server (when one is set up):
/// the caller then waits for the server's first probe before routing it.
pub fn is_server_path(method: &str, path: &str, own_user: Option<&str>) -> bool {
    rule(method, path, own_user).is_some()
}

/// Where `method path` goes. `forced` comes from [`with_target`];
/// `real_subscription` is asked only for the background upload.
pub fn route(
    state: &State,
    method: &str,
    path: &str,
    forced: Option<Target>,
    own_user: Option<&str>,
    real_subscription: impl FnOnce() -> bool,
) -> Route {
    // the session's own calls never leave official Hydra
    if under(path, "/auth") {
        return Route::Official;
    }
    let server = || match &state.url {
        Some(url) => Route::SelfHosted(url.clone()),
        None => Route::Refused("no self-hosted server is set up".into()),
    };
    match forced {
        Some(Target::Official) => return Route::Official,
        Some(Target::SelfHosted) => return server(),
        None => {}
    }
    let Some(need) = rule(method, path, own_user) else {
        return Route::Official;
    };
    let missing = |feature: &str| {
        Route::Refused(format!(
            "the self-hosted server doesn't offer {feature} (or hasn't answered yet)"
        ))
    };
    match need {
        // without a server, `server()` refuses it
        Need::ServerOnly(feature) => {
            if state.url.is_none() || state.supports(feature) {
                server()
            } else {
                missing(feature)
            }
        }
        _ if state.url.is_none() => Route::Official,
        Need::Feature(None) => server(),
        Need::Feature(Some(feature)) => {
            if state.supports(feature) {
                server()
            } else {
                missing(feature)
            }
        }
        Need::Optional(feature) => {
            if state.supports(feature) {
                server()
            } else {
                Route::Official
            }
        }
        Need::BackgroundImage => {
            if !real_subscription() && state.supports("banners") {
                server()
            } else {
                Route::Official
            }
        }
    }
}

thread_local! {
    static FORCED: Cell<Option<Target>> = const { Cell::new(None) };
}

/// Runs `f` with every request on this thread sent to `target` (the dual
/// writes and the fallbacks). Nests; the innermost wins.
pub fn with_target<R>(target: Target, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Target>);
    impl Drop for Restore {
        fn drop(&mut self) {
            FORCED.with(|forced| forced.set(self.0));
        }
    }
    let _restore = Restore(FORCED.with(|forced| forced.replace(Some(target))));
    f()
}

/// The host [`with_target`] forced on this thread, if any.
pub fn forced_target() -> Option<Target> {
    FORCED.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::Capabilities;

    const URL: &str = "https://cloud.example.com";

    fn official() -> State {
        State::default()
    }

    fn server(features: &[&str]) -> State {
        State {
            url: Some(URL.into()),
            capabilities: Some(Capabilities {
                url: URL.into(),
                version: Some("5.0.1".into()),
                features: features.iter().map(|f| f.to_string()).collect(),
            }),
        }
    }

    fn everything() -> State {
        server(&[
            "cloud-saves-v2",
            "emulation-saves",
            "custom-artwork",
            "achievements",
            "playtime",
            "download-sources",
            "banners",
            "souvenirs",
            "hidden-games",
            "achievements-combined",
            "screenshots-hd",
        ])
    }

    fn go(state: &State, method: &str, path: &str) -> Route {
        route(state, method, path, None, Some("me"), || false)
    }

    fn to_server() -> Route {
        Route::SelfHosted(URL.into())
    }

    #[test]
    fn without_a_server_everything_stays_official() {
        for path in [
            "/profile/cloud-saves/prepare-snapshot",
            "/profile/emulation-saves",
            "/profile/download-sources?take=20",
            "/profile/games/steam/123/artwork/hero",
            "/presigned-urls/background-image",
            "/profile/souvenirs/abc",
        ] {
            assert_eq!(go(&official(), "post", path), Route::Official, "{path}");
        }
    }

    #[test]
    fn storage_features_go_to_the_server() {
        let state = everything();
        for (method, path) in [
            ("post", "/profile/cloud-saves/prepare-snapshot"),
            ("post", "/profile/cloud-saves/commit-snapshot"),
            (
                "get",
                "/profile/cloud-saves/snapshots?shop=steam&objectId=1",
            ),
            ("get", "/profile/emulation-saves"),
            ("delete", "/profile/emulation-saves/abc"),
            ("get", "/profile/download-sources?take=20&skip=0"),
            ("delete", "/profile/download-sources?url=x&all=false"),
            ("get", "/profile/games/artwork"),
            ("put", "/profile/games/steam/123/artwork/hero/upload-url"),
            ("delete", "/profile/games/steam/123/artwork/icon"),
            ("delete", "/profile/banner"),
            ("get", "/profile/banners/user1"),
            ("put", "/profile/hidden-games"),
            ("post", "/profile/playtime"),
            ("get", "/profile/playtime/user1"),
            ("get", "/profile/stats/user1"),
            ("get", "/profile/members/user1"),
            ("put", "/profile/game-links"),
            ("get", "/profile/hd-screenshots/lookup?ids=a"),
        ] {
            assert_eq!(go(&state, method, path), to_server(), "{method} {path}");
        }
    }

    #[test]
    fn official_paths_never_go_to_the_server() {
        let state = everything();
        for (method, path) in [
            ("post", "/auth/refresh"),
            ("get", "/profile/me?includeWorkwondersJwt=false"),
            ("get", "/profile/games"),
            ("put", "/profile/games/batch"),
            ("put", "/profile/games/steam/123/playtime"),
            ("put", "/profile/games/steam/123/save-stats"),
            ("put", "/profile/games/achievements"),
            ("get", "/profile/achievements/combined"),
            ("post", "/presigned-urls/screenshot"),
            ("post", "/presigned-urls/profile-image"),
            ("get", "/profile/screenshots"),
            ("get", "/hosters/availability"),
            ("get", "/users/me/play-activity"),
            ("get", "/profile/bannerx"),
            ("get", "/profile/user1"),
            ("get", "/users/other/souvenirs"),
            ("get", "/users/me/games/achievements/compare"),
        ] {
            assert_eq!(go(&state, method, path), Route::Official, "{method} {path}");
        }
    }

    #[test]
    fn a_feature_the_server_lacks_fails_closed() {
        let state = server(&["cloud-saves-v2"]);
        assert_eq!(
            go(&state, "get", "/profile/cloud-saves/snapshots"),
            to_server()
        );
        assert!(matches!(
            go(&state, "get", "/profile/emulation-saves"),
            Route::Refused(_)
        ));
        // no answer from the server yet: nothing is known to be offered
        let unknown = State {
            url: Some(URL.into()),
            capabilities: None,
        };
        assert!(matches!(
            go(&unknown, "post", "/profile/cloud-saves/prepare-snapshot"),
            Route::Refused(_)
        ));
        // capabilities read from another URL say nothing about this one
        let mut stale = everything();
        stale.url = Some("https://other.example.com".into());
        assert!(matches!(
            go(&stale, "get", "/profile/emulation-saves"),
            Route::Refused(_)
        ));
        // members needs no feature
        assert_eq!(
            go(&unknown, "get", "/profile/members/u"),
            Route::SelfHosted(URL.into())
        );
    }

    #[test]
    fn hd_screenshots_are_never_sent_to_official() {
        assert!(matches!(
            go(&official(), "get", "/profile/hd-screenshots/lookup"),
            Route::Refused(_)
        ));
        assert!(matches!(
            go(&server(&[]), "get", "/profile/hd-screenshots/lookup"),
            Route::Refused(_)
        ));
    }

    #[test]
    fn souvenirs_follow_the_capability() {
        let with = server(&["souvenirs"]);
        let without = server(&[]);
        for path in [
            "/presigned-urls/achievement-image",
            "/profile/souvenirs/abc/visibility",
            "/profile/souvenirs-visibility",
            "/users/me/souvenirs?take=12",
            "/users/me/souvenirs/abc/like",
            "/users/me/games/achievements",
        ] {
            assert_eq!(go(&with, "post", path), to_server(), "{path}");
            assert_eq!(go(&without, "post", path), Route::Official, "{path}");
        }
    }

    #[test]
    fn the_background_upload_follows_the_real_subscription() {
        let state = everything();
        let path = "/presigned-urls/background-image";
        assert_eq!(
            route(&state, "post", path, None, None, || false),
            to_server()
        );
        assert_eq!(
            route(&state, "post", path, None, None, || true),
            Route::Official
        );
        assert_eq!(
            route(&server(&[]), "post", path, None, None, || false),
            Route::Official
        );
    }

    #[test]
    fn a_forced_target_wins_except_for_auth() {
        let state = everything();
        assert_eq!(
            route(
                &state,
                "put",
                "/profile/games/achievements",
                Some(Target::SelfHosted),
                None,
                || false
            ),
            to_server()
        );
        assert_eq!(
            route(
                &state,
                "get",
                "/profile/cloud-saves/snapshots",
                Some(Target::Official),
                None,
                || false
            ),
            Route::Official
        );
        assert_eq!(
            route(
                &state,
                "post",
                "/auth/refresh",
                Some(Target::SelfHosted),
                None,
                || false
            ),
            Route::Official
        );
        assert!(matches!(
            route(
                &official(),
                "get",
                "/x",
                Some(Target::SelfHosted),
                None,
                || false
            ),
            Route::Refused(_)
        ));
    }

    #[test]
    fn only_official_401s_sign_out() {
        assert!(Route::Official.signs_out_on_401());
        assert!(!to_server().signs_out_on_401());
        assert!(!Route::Refused(String::new()).signs_out_on_401());
    }

    #[test]
    fn with_target_nests_and_restores() {
        assert_eq!(forced_target(), None);
        with_target(Target::SelfHosted, || {
            assert_eq!(forced_target(), Some(Target::SelfHosted));
            with_target(Target::Official, || {
                assert_eq!(forced_target(), Some(Target::Official));
            });
            assert_eq!(forced_target(), Some(Target::SelfHosted));
        });
        assert_eq!(forced_target(), None);
    }
}
