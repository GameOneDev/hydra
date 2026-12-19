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
/// (achievements and souvenirs mirrored to the server) and the reads only the
/// server can answer for a feature official Hydra also has.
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

    /// Sent to the server (it has its own request slots, see `api_gate`).
    pub fn is_self_hosted(&self) -> bool {
        matches!(self, Route::SelfHosted(_))
    }
}

/// What a matched request needs from the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    /// Goes to the server when one is configured, and only if it advertises
    /// the feature (`None`: every server version has it).
    Feature(Option<&'static str>),
    /// Like `Feature`, but official Hydra has no such path (only the fork's
    /// server answers it): without a server it's refused rather than sent
    /// there, so a caller that forgets its own gate can't leak a fork-only
    /// request (or a user id in its path) to official Hydra.
    ServerOnly(Option<&'static str>),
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
///
/// Two kinds of rows. `Feature` rows are paths official Hydra also has (a
/// Hydra Cloud storage feature): they go to the server when one is set up,
/// and to official Hydra otherwise. `ServerOnly` rows are the fork's own
/// paths: never sent to official Hydra.
///
/// Not here: the user's own achievement list (the server learns of unlocks
/// only from `PUT /profile/games/achievements`, which official Hydra must
/// keep getting, so those are mirrored to both hosts with [`with_target`]);
/// souvenirs ([`super::souvenirs`]: the upload host needs the real
/// subscription, which the state can't see, a profile's list is read from
/// both, and a souvenir's writes follow the host that listed it, chosen in
/// `route_request`); and the profile background upload (official's for a
/// real subscriber; [`super::banner`] sends it to the server with
/// [`with_target`] otherwise).
fn rule(path: &str) -> Option<Need> {
    let seg = segments(path);
    let p = bare(path);
    let profile = seg.first() == Some(&"profile");
    // /profile/games/{shop}/{objectId}/artwork[/...]
    if profile && seg.len() >= 5 && seg[1] == "games" && seg[4] == "artwork" {
        return Some(Need::Feature(Some("custom-artwork")));
    }
    let need = if p == "/profile/cloud-saves/all-snapshots"
        || (profile
            && seg.get(1) == Some(&"cloud-saves")
            && seg.get(2) == Some(&"snapshots")
            && (seg.len() == 4 || (seg.len() == 5 && seg[4] == "restore")))
    {
        // the fork's Cloud Save Manager: every game's snapshots, and one
        // snapshot by id (deleted or restored)
        Need::ServerOnly(Some("cloud-saves-v2"))
    } else if under(p, "/profile/cloud-saves") {
        Need::Feature(Some("cloud-saves-v2"))
    } else if under(p, "/profile/games/artifacts") {
        // v1 backups: upstream v5 dropped them, only the server keeps them
        Need::ServerOnly(Some("cloud-saves-legacy"))
    } else if under(p, "/profile/emulation-saves") {
        Need::Feature(Some("emulation-saves"))
    } else if under(p, "/profile/download-sources") {
        Need::Feature(Some("download-sources"))
    } else if p == "/profile/games/artwork"
        || (profile && seg.len() == 4 && seg[1] == "games" && seg[2] == "artwork")
    {
        // every game's custom artwork, the user's own or another user's
        Need::ServerOnly(Some("custom-artwork"))
    } else if p == "/profile/banner" || under(p, "/profile/banners") {
        Need::ServerOnly(Some("banners"))
    } else if under(p, "/profile/hidden-games") {
        Need::ServerOnly(Some("hidden-games"))
    } else if under(p, "/profile/playtime") {
        Need::ServerOnly(Some("playtime"))
    } else if under(p, "/profile/stats") {
        Need::ServerOnly(Some("achievements"))
    } else if profile
        && seg.len() == 3
        && seg[1] == "achievements"
        && seg[2] != "combined"
        && !seg[2].is_empty()
    {
        // /profile/achievements/{userId}: a user's unlocks as the server
        // saw them (`combined` is official Hydra's)
        Need::ServerOnly(Some("achievements"))
    } else if under(p, "/profile/members") {
        Need::ServerOnly(None)
    } else if under(p, super::admin::ROLE_PATH) {
        // the account's admin role on the server and the panel's one-time
        // sign-in link (`/session`): the official token must never carry
        // them to official Hydra
        Need::ServerOnly(Some(super::admin::FEATURE))
    } else if under(p, "/profile/game-links") {
        Need::ServerOnly(Some("achievements-combined"))
    } else if under(p, "/profile/hd-screenshots") {
        Need::ServerOnly(Some("screenshots-hd"))
    } else {
        return None;
    };
    Some(need)
}

/// Whether the table sends this request to the server (when one is set up):
/// the caller then waits for the server's first probe before routing it.
pub fn is_server_path(path: &str) -> bool {
    rule(path).is_some()
}

/// Why a request isn't sent while the server says this launcher is too old
/// for it ([`State::client_blocked`]).
pub(crate) const CLIENT_BLOCKED: &str =
    "this launcher is older than the self-hosted server's minimum: update Hydra";

/// Where `path` goes. `forced` comes from [`with_target`].
pub fn route(state: &State, path: &str, forced: Option<Target>) -> Route {
    // the session's own calls never leave official Hydra
    if under(path, "/auth") {
        return Route::Official;
    }
    // the server says this launcher is too old for it: nothing goes to it
    // (and nothing falls back to official Hydra)
    let blocked = state.client_blocked();
    let server = || match &state.url {
        Some(_) if blocked => Route::Refused(CLIENT_BLOCKED.into()),
        Some(url) => Route::SelfHosted(url.clone()),
        None => Route::Refused("no self-hosted server is set up".into()),
    };
    let need = rule(path);
    match forced {
        // a fork-only path never goes to official Hydra, even forced
        Some(Target::Official) if matches!(need, Some(Need::ServerOnly(_))) => {
            return Route::Refused("only the self-hosted server has this path".into());
        }
        Some(Target::Official) => return Route::Official,
        Some(Target::SelfHosted) => return server(),
        None => {}
    }
    let Some(need) = need else {
        return Route::Official;
    };
    let missing = |feature: &str| {
        Route::Refused(format!(
            "the self-hosted server doesn't offer {feature} (or hasn't answered yet)"
        ))
    };
    match need {
        // without a server, `server()` refuses it
        Need::ServerOnly(None) => server(),
        Need::ServerOnly(Some(feature)) => {
            if state.url.is_none() || blocked || state.supports(feature) {
                server()
            } else {
                missing(feature)
            }
        }
        _ if state.url.is_none() => Route::Official,
        Need::Feature(None) => server(),
        Need::Feature(Some(_)) if blocked => server(),
        Need::Feature(Some(feature)) => {
            if state.supports(feature) {
                server()
            } else {
                missing(feature)
            }
        }
    }
}

thread_local! {
    static FORCED: Cell<Option<Target>> = const { Cell::new(None) };
}

/// Runs `f` with every request on this thread sent to `target` (the dual
/// writes). Thread-local: a thread `f` spawns isn't forced. Nests; the
/// innermost wins.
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
                launcher: None,
            }),
        }
    }

    fn everything() -> State {
        server(&[
            "cloud-saves-v2",
            "launcher-5",
            "cloud-saves-legacy",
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
            "admin-panel",
        ])
    }

    fn go(state: &State, _method: &str, path: &str) -> Route {
        route(state, path, None)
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
            ("get", "/profile/cloud-saves/all-snapshots"),
            ("delete", "/profile/cloud-saves/snapshots/snap1"),
            ("post", "/profile/cloud-saves/snapshots/snap1/restore"),
            ("get", "/profile/games/artifacts?shop=steam&objectId=1"),
            ("delete", "/profile/games/artifacts/a1"),
            ("get", "/profile/games/artwork/user1"),
            ("put", "/profile/banner"),
            ("get", "/profile/achievements/user1"),
            ("get", "/profile/server-admin"),
            ("post", "/profile/server-admin/session"),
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
        let state = server(&["cloud-saves-v2", "launcher-5"]);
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
        // members needs no feature: every server version answers it, even
        // before its first probe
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

    /// The fork's own paths: official Hydra has none of them, so without a
    /// server they're refused, never sent there (a caller that forgets its
    /// gate can't leak a user id to official Hydra).
    const FORK_ONLY: &[(&str, &str)] = &[
        ("get", "/profile/cloud-saves/all-snapshots"),
        ("delete", "/profile/cloud-saves/snapshots/snap1"),
        ("post", "/profile/cloud-saves/snapshots/snap1/restore"),
        ("get", "/profile/games/artifacts?shop=steam&objectId=1"),
        ("post", "/profile/games/artifacts/a1/toggle-freeze"),
        ("get", "/profile/games/artwork"),
        ("get", "/profile/games/artwork/user1"),
        ("put", "/profile/banner"),
        ("delete", "/profile/banner"),
        ("get", "/profile/banners/user1"),
        ("put", "/profile/hidden-games"),
        ("post", "/profile/playtime"),
        ("get", "/profile/playtime/user1"),
        ("get", "/profile/stats/user1"),
        ("get", "/profile/achievements/user1"),
        ("get", "/profile/members/user1"),
        ("put", "/profile/game-links"),
        ("get", "/profile/hd-screenshots/lookup"),
        ("get", "/profile/server-admin"),
        ("post", "/profile/server-admin/session"),
    ];

    #[test]
    fn fork_only_paths_are_never_sent_to_official() {
        for (method, path) in FORK_ONLY {
            assert!(
                matches!(go(&official(), method, path), Route::Refused(_)),
                "{method} {path}"
            );
        }
        // a server that lacks the feature refuses too (members needs none)
        for (method, path) in FORK_ONLY {
            let route = go(&server(&[]), method, path);
            if path.starts_with("/profile/members") {
                assert_eq!(route, to_server());
            } else {
                assert!(matches!(route, Route::Refused(_)), "{method} {path}");
            }
        }
    }

    #[test]
    fn the_admin_panel_paths_never_reach_official() {
        // the role check and the one-time sign-in link carry the official
        // token: never to official Hydra, whatever the state or the forced
        // host, and only to a server that offers the panel
        let paths = [
            ("get", "/profile/server-admin"),
            ("post", "/profile/server-admin/session"),
        ];
        let without_panel = server(&["cloud-saves-v2", "launcher-5", "banners"]);
        let unknown = State {
            url: Some(URL.into()),
            capabilities: None,
        };
        for (method, path) in paths {
            assert_eq!(
                go(&server(&["admin-panel"]), method, path),
                to_server(),
                "{method} {path}"
            );
            for state in [&official(), &without_panel, &unknown] {
                let route = go(state, method, path);
                assert!(matches!(route, Route::Refused(_)), "{method} {path}");
                assert!(!route.signs_out_on_401(), "{method} {path}");
            }
            for state in [official(), without_panel.clone(), everything()] {
                assert!(
                    matches!(
                        route(&state, path, Some(Target::Official)),
                        Route::Refused(_)
                    ),
                    "{method} {path}"
                );
            }
        }
        // neighbours aren't the panel's
        assert_eq!(
            go(&everything(), "get", "/profile/server-adminx"),
            Route::Official
        );
    }

    #[test]
    fn official_paths_next_to_fork_ones_stay_official() {
        // same prefixes as fork rows, but official Hydra's own requests
        let state = everything();
        for (method, path) in [
            (
                "get",
                "/profile/achievements/combined?shop=steam&objectId=1",
            ),
            ("get", "/profile/games/steam/123"),
            ("get", "/profile/games/hidden"),
            ("put", "/profile/games/steam/123/hide"),
            ("put", "/profile/games/steam/123/conceal"),
        ] {
            assert_eq!(go(&state, method, path), Route::Official, "{method} {path}");
        }
        // by-game snapshot listing and deletion are official Hydra's too
        assert_eq!(
            go(
                &official(),
                "get",
                "/profile/cloud-saves/snapshots?shop=steam&objectId=1"
            ),
            Route::Official
        );
    }

    #[test]
    fn the_table_leaves_souvenirs_and_banner_uploads_to_their_modules() {
        // decided outside the table (see `rule`): the table alone says
        // official
        let state = everything();
        for (method, path) in [
            ("post", "/presigned-urls/achievement-image"),
            ("get", "/profile/souvenirs/abc"),
            ("patch", "/profile/souvenirs/abc/visibility"),
            ("put", "/profile/souvenirs-visibility"),
            ("get", "/users/me/souvenirs?take=12"),
            ("post", "/users/me/souvenirs/abc/like"),
            ("get", "/users/me/games/achievements?shop=steam&objectId=1"),
            ("post", "/presigned-urls/background-image"),
        ] {
            assert_eq!(go(&state, method, path), Route::Official, "{method} {path}");
        }
    }

    #[test]
    fn a_forced_target_wins_except_for_auth() {
        let state = everything();
        assert_eq!(
            route(
                &state,
                "/profile/games/achievements",
                Some(Target::SelfHosted)
            ),
            to_server()
        );
        assert_eq!(
            route(
                &state,
                "/profile/cloud-saves/snapshots",
                Some(Target::Official)
            ),
            Route::Official
        );
        assert_eq!(
            route(&state, "/auth/refresh", Some(Target::SelfHosted)),
            Route::Official
        );
        assert!(matches!(
            route(&official(), "/x", Some(Target::SelfHosted)),
            Route::Refused(_)
        ));
        // forcing official Hydra never sends it a fork-only path
        for (_, path) in FORK_ONLY {
            assert!(
                matches!(
                    route(&state, path, Some(Target::Official)),
                    Route::Refused(_)
                ),
                "{path}"
            );
        }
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
