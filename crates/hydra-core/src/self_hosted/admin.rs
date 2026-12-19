//! Fork: the self-hosted server's admin panel for a Hydra account the
//! server lists as one of its admins (capability `admin-panel`).
//!
//! - [`is_admin`] asks the server whether the signed-in account is an
//!   admin (`GET /profile/server-admin` → `{"admin": bool}`). Only the
//!   server's answer (or a 401/403) is a definite no; a failure is "don't
//!   know", so the role is never granted on one and an open panel isn't
//!   torn down by a blip. Nothing here signs the user out (the server's
//!   401 doesn't: see `router::Route::signs_out_on_401`).
//! - [`open_session`] asks it for a one-time sign-in link
//!   (`POST /profile/server-admin/session` → `{"path": "/admin/auth/<code>",
//!   "expiresInSeconds": 60}`): the link is joined onto the configured
//!   server URL (never a URL the server names) and loaded by the launcher's
//!   admin webview, which gets the panel's cookie from it. The launcher's
//!   token itself never goes into a URL.
//! - [`navigation`], [`new_window`] and [`download_allowed`] are the
//!   webview's policy: the server's origin stays in the window, its signed
//!   storage links and every other site open in the system browser.
//!
//! Both requests are `ServerOnly` rows of the router: without a server
//! offering `admin-panel` they're refused, never sent to official Hydra.

use std::time::Duration;

use serde_json::Value;

use crate::api::{ApiError, HydraApi, Options};

/// The capability a server advertises when its accounts can open the panel
/// from the launcher.
pub const FEATURE: &str = "admin-panel";

/// The role check.
pub const ROLE_PATH: &str = "/profile/server-admin";
/// The one-time sign-in link.
pub const SESSION_PATH: &str = "/profile/server-admin/session";
/// What the server's link must look like (then one url-safe code).
pub const AUTH_PREFIX: &str = "/admin/auth/";
/// The longest code accepted (the server's are about 43 characters).
const MAX_CODE: usize = 256;

fn options() -> Options {
    Options {
        needs_auth: true,
        timeout: Some(Duration::from_secs(10)),
    }
}

/// Why the panel couldn't be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// Signed out, no server, or a server without the panel.
    Unavailable,
    /// The server says this account isn't one of its admins (403).
    NotAdmin,
    /// The server couldn't be reached, or answered something unexpected.
    Failed(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Unavailable => f.write_str("the server doesn't offer the admin panel"),
            OpenError::NotAdmin => f.write_str("this account isn't an admin of the server"),
            OpenError::Failed(error) => f.write_str(error),
        }
    }
}

/// Whether the signed-in account is an admin of the configured server:
/// `Some(false)` without a server offering the panel, signed out, or when
/// the server says no (`{"admin": false}`, 401, 403); `None` when it
/// couldn't be told (the server known to be down, a timeout, a 5xx, an odd
/// answer), so a caller keeps what it knew instead of treating a blip as
/// a removal. Worker threads only.
pub fn is_admin(api: &HydraApi) -> Option<bool> {
    if !super::is_enabled() || !api.is_logged_in() || !super::offers_after_probe(FEATURE) {
        return Some(false);
    }
    if !super::offers_answering(FEATURE) {
        return None;
    }
    match api.get(ROLE_PATH, &[], options()) {
        Ok(body) => {
            let admin = body.get("admin").and_then(Value::as_bool);
            if admin.is_none() {
                log::warn!("self-hosted: the server's admin role answer is malformed");
            }
            admin
        }
        Err(
            ApiError::NotLoggedIn
            | ApiError::Status {
                status: 401 | 403, ..
            },
        ) => Some(false),
        Err(error) => {
            log::warn!("self-hosted: couldn't ask whether the account is an admin: {error}");
            None
        }
    }
}

/// A fresh one-time link that signs the admin webview in: the configured
/// server URL with the server's `/admin/auth/<code>` path. Worker threads
/// only.
pub fn open_session(api: &HydraApi) -> Result<String, OpenError> {
    if !api.is_logged_in() {
        return Err(OpenError::Unavailable);
    }
    let Some(base) = super::url() else {
        return Err(OpenError::Unavailable);
    };
    if !super::offers_after_probe(FEATURE) {
        return Err(OpenError::Unavailable);
    }
    let body = match api.post(SESSION_PATH, &Value::Null, options()) {
        Ok(body) => body,
        Err(ApiError::Status { status: 403, .. }) => return Err(OpenError::NotAdmin),
        Err(ApiError::NotLoggedIn) => return Err(OpenError::Unavailable),
        Err(error) => return Err(OpenError::Failed(error.to_string())),
    };
    // the link is for the server the request went to
    if super::url().as_deref() != Some(base.as_str()) {
        return Err(OpenError::Failed("the self-hosted server changed".into()));
    }
    session_url(&base, &body)
        .ok_or_else(|| OpenError::Failed("the server's sign-in link is malformed".into()))
}

/// `base` joined with the answer's `path`, when it is `/admin/auth/` and
/// one url-safe code (nothing that could lead the webview elsewhere).
pub fn session_url(base: &str, body: &Value) -> Option<String> {
    let path = body.get("path")?.as_str()?;
    let code = path.strip_prefix(AUTH_PREFIX)?;
    let url_safe = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if code.is_empty() || code.len() > MAX_CODE || !code.chars().all(url_safe) {
        return None;
    }
    let base = base.trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}{path}"))
}

/// The origin (scheme, host, port) of `url`, as the webview compares it;
/// `None` for an opaque origin.
pub fn origin_of(url: &str) -> Option<String> {
    let origin = url::Url::parse(url).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// The server's signed storage links (`{public_url}/storage/<token>`):
/// they need no cookie, and the system browser downloads them.
fn is_storage(url: &url::Url) -> bool {
    url.path().starts_with("/storage/")
}

/// The panel's own downloads (`window.open` on `/admin/api/.../download`):
/// they need its cookie.
fn is_panel_download(url: &url::Url) -> bool {
    let path = url.path();
    path.starts_with("/admin/api/") && path.ends_with("/download")
}

fn is_web(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// What the admin webview does with a navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigation {
    /// Load it in the window.
    Allow,
    /// Open it in the system browser instead.
    External,
    /// Neither.
    Deny,
}

/// The webview's navigation policy: the server's origin (and its own blob
/// downloads) stays, its signed storage links and other sites go to the
/// system browser, anything else is refused.
pub fn navigation(server_origin: &str, url: &str) -> Navigation {
    if url == "about:blank" {
        return Navigation::Allow;
    }
    let Ok(parsed) = url::Url::parse(url) else {
        return Navigation::Deny;
    };
    let same_origin = origin_of(url).as_deref() == Some(server_origin);
    match parsed.scheme() {
        // the panel's exports (`URL.createObjectURL`), saved by the download
        // handler
        "blob" if same_origin => Navigation::Allow,
        _ if is_web(&parsed) && same_origin && !is_storage(&parsed) => Navigation::Allow,
        _ if is_web(&parsed) => Navigation::External,
        _ => Navigation::Deny,
    }
}

/// What the admin webview does with a new-window request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewWindow {
    /// Load it in the admin window itself: the panel's downloads
    /// (`window.open` on `/admin/api/.../download`) need its cookie, and
    /// they answer with a file or a redirect to a signed storage link.
    Here,
    /// Open it in the system browser.
    External,
    /// Ignore it.
    Deny,
}

/// The webview's new-window policy (no window is ever opened by the page):
/// only the panel's downloads load in place, so a link it opens in a new
/// tab (a reported picture, its storage links) never replaces the panel.
pub fn new_window(server_origin: &str, url: &str) -> NewWindow {
    let Ok(parsed) = url::Url::parse(url) else {
        return NewWindow::Deny;
    };
    if !is_web(&parsed) {
        return NewWindow::Deny;
    }
    if origin_of(url).as_deref() == Some(server_origin) && is_panel_download(&parsed) {
        NewWindow::Here
    } else {
        NewWindow::External
    }
}

/// A download the admin webview saves (to the user's Downloads folder):
/// the server's own files and the panel's exports, nothing else.
pub fn download_allowed(server_origin: &str, url: &str) -> bool {
    if url.starts_with("data:") {
        return true;
    }
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    (parsed.scheme() == "blob" || is_web(&parsed))
        && origin_of(url).as_deref() == Some(server_origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::{State, test_server, with_test_state, with_test_status_error};
    use serde_json::json;

    const CODE: &str = "q3Vb8m4_xZ-T0pLr9sYk2cWn6hJd1fGa5eUi7oQtRyA";

    fn server(admin: bool) -> (String, test_server::Log) {
        test_server::serve_requests(move |request| match request.path.as_str() {
            ROLE_PATH => (200, json!({ "admin": admin }).to_string()),
            SESSION_PATH if request.method == "POST" && admin => (
                200,
                json!({ "path": format!("/admin/auth/{CODE}"), "expiresInSeconds": 60 })
                    .to_string(),
            ),
            SESSION_PATH => (
                403,
                r#"{"code":"FORBIDDEN","message":"not an admin"}"#.into(),
            ),
            _ => (404, "{}".into()),
        })
    }

    #[test]
    fn the_role_is_read_from_the_server_only_when_it_offers_the_panel() {
        let (base, log) = server(true);
        let api = HydraApi::for_tests(&base, "u1");
        // no server, or one without the panel: a definite no, nothing asked
        assert_eq!(
            with_test_state(State::default(), || is_admin(&api)),
            Some(false)
        );
        assert_eq!(
            with_test_state(test_server::server_state(&base, &["banners"]), || {
                is_admin(&api)
            }),
            Some(false)
        );
        assert!(test_server::requests(&log).is_empty());

        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            assert_eq!(is_admin(&api), Some(true));
        });
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("GET", ROLE_PATH)
        );

        // a server known to be down isn't asked, and that says nothing
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            with_test_status_error(|| assert_eq!(is_admin(&api), None));
        });
        assert_eq!(test_server::requests(&log).len(), 1);

        // signed out: a definite no, nothing asked
        api.clear_session();
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            assert_eq!(is_admin(&api), Some(false));
        });
        assert_eq!(test_server::requests(&log).len(), 1);
    }

    #[test]
    fn only_the_servers_no_is_a_removal_and_a_failure_is_unknown() {
        for (status, body, expected) in [
            (200, r#"{"admin":true}"#, Some(true)),
            (200, r#"{"admin":false}"#, Some(false)),
            (401, r#"{"code":"UNAUTHORIZED"}"#, Some(false)),
            (403, r#"{"code":"FORBIDDEN"}"#, Some(false)),
            (200, r#"{"admin":"yes"}"#, None),
            (200, r#"{}"#, None),
            (500, r#"{}"#, None),
            (502, r#"{}"#, None),
            (429, r#"{}"#, None),
        ] {
            let base = test_server::serve(move |_| (status, body.into()));
            let api = HydraApi::for_tests(&base, "u1");
            with_test_state(test_server::server_state(&base, &[FEATURE]), || {
                assert_eq!(is_admin(&api), expected, "{status} {body}");
            });
            // the server's 401 doesn't sign the user out
            assert!(api.is_logged_in(), "{status} {body}");
        }

        // an unreachable server is unknown, not a removal
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let down = with_test_state(
            test_server::server_state("http://127.0.0.1:9", &[FEATURE]),
            || is_admin(&api),
        );
        assert_eq!(down, None);
    }

    #[test]
    fn a_session_link_is_the_configured_url_with_the_servers_code() {
        let (base, log) = server(true);
        let api = HydraApi::for_tests(&base, "u1");
        let url = with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            open_session(&api)
        });
        assert_eq!(url, Ok(format!("{base}/admin/auth/{CODE}")));
        let sent = test_server::requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            (sent[0].method.as_str(), sent[0].path.as_str()),
            ("POST", SESSION_PATH)
        );
    }

    #[test]
    fn a_session_is_refused_to_a_non_admin_and_without_the_panel() {
        let (base, log) = server(false);
        let api = HydraApi::for_tests(&base, "u1");
        with_test_state(test_server::server_state(&base, &[FEATURE]), || {
            assert_eq!(open_session(&api), Err(OpenError::NotAdmin));
        });
        assert!(api.is_logged_in());
        with_test_state(test_server::server_state(&base, &[]), || {
            assert_eq!(open_session(&api), Err(OpenError::Unavailable));
        });
        with_test_state(State::default(), || {
            assert_eq!(open_session(&api), Err(OpenError::Unavailable));
        });
        assert_eq!(test_server::requests(&log).len(), 1);

        // an unreachable server is a failure, not "not an admin"
        let api = HydraApi::for_tests("http://127.0.0.1:9", "u1");
        let down = with_test_state(
            test_server::server_state("http://127.0.0.1:9", &[FEATURE]),
            || open_session(&api),
        );
        assert!(matches!(down, Err(OpenError::Failed(_))), "{down:?}");
    }

    #[test]
    fn only_an_admin_auth_path_with_a_url_safe_code_is_joined() {
        let base = "https://cloud.example.com:8443";
        let link = |path: &str| session_url(base, &json!({ "path": path }));
        assert_eq!(
            link(&format!("/admin/auth/{CODE}")),
            Some(format!("{base}/admin/auth/{CODE}"))
        );
        assert_eq!(
            session_url(
                "https://cloud.example.com/",
                &json!({"path": "/admin/auth/abc"})
            ),
            Some("https://cloud.example.com/admin/auth/abc".into())
        );
        for bad in [
            "/admin/auth/",
            "/admin/auth/abc/def",
            "/admin/auth/abc?next=https://evil",
            "/admin/auth/abc#x",
            "/admin/auth/../../x",
            "/admin/auth/a%2Fb",
            "/admin",
            "https://evil.example.com/admin/auth/abc",
            "//evil.example.com/admin/auth/abc",
            "admin/auth/abc",
        ] {
            assert_eq!(link(bad), None, "{bad}");
        }
        assert_eq!(link(&format!("/admin/auth/{}", "a".repeat(300))), None);
        assert_eq!(session_url(base, &json!({"path": 5})), None);
        assert_eq!(session_url(base, &json!({})), None);
    }

    #[test]
    fn the_webview_keeps_to_the_servers_origin() {
        let origin = origin_of("http://192.168.1.5:8080").unwrap();
        assert_eq!(origin, "http://192.168.1.5:8080");
        let nav = |url: &str| navigation(&origin, url);
        assert_eq!(nav("about:blank"), Navigation::Allow);
        assert_eq!(nav("http://192.168.1.5:8080/admin"), Navigation::Allow);
        assert_eq!(
            nav("http://192.168.1.5:8080/admin/auth/x"),
            Navigation::Allow
        );
        assert_eq!(
            nav("blob:http://192.168.1.5:8080/0b8f-4c1e"),
            Navigation::Allow
        );
        // another port, scheme or host is another site
        for other in [
            "http://192.168.1.5:9000/admin",
            "https://192.168.1.5:8080/admin",
            "http://192.168.1.6:8080/admin",
            "https://github.com/GameOneDev/hydra-server",
            "http://192.168.1.5:8080/storage/signed-token",
        ] {
            assert_eq!(nav(other), Navigation::External, "{other}");
        }
        for refused in [
            "blob:https://evil.example.com/0b8f",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "hydralauncher://auth",
            "not a url",
        ] {
            assert_eq!(nav(refused), Navigation::Deny, "{refused}");
        }
    }

    #[test]
    fn the_panels_new_windows_load_in_place_or_open_outside() {
        let origin = origin_of("https://cloud.example.com").unwrap();
        let open = |url: &str| new_window(&origin, url);
        assert_eq!(
            open("https://cloud.example.com/admin/api/backups/b.db/download"),
            NewWindow::Here
        );
        assert_eq!(
            open("https://cloud.example.com/admin/api/cloud-saves/c1/files/ab12/download"),
            NewWindow::Here
        );
        // anything else the panel opens in a new tab must not replace it
        for outside in [
            "https://cloud.example.com/storage/signed",
            "https://cloud.example.com/images/souvenirs/u/x.png",
            "https://cloud.example.com/admin",
            "https://cloud.example.com/admin/api/session",
            "https://cloud.example.com/download",
            // a download path on another origin
            "https://evil.example.com/admin/api/backups/b.db/download",
        ] {
            assert_eq!(open(outside), NewWindow::External, "{outside}");
        }
        assert_eq!(open("https://example.org/docs"), NewWindow::External);
        assert_eq!(open("file:///tmp/x"), NewWindow::Deny);
        assert_eq!(open("javascript:void(0)"), NewWindow::Deny);
    }

    #[test]
    fn only_the_servers_own_downloads_are_saved() {
        let origin = origin_of("https://cloud.example.com").unwrap();
        let saved = |url: &str| download_allowed(&origin, url);
        assert!(saved("blob:https://cloud.example.com/1234"));
        assert!(saved(
            "https://cloud.example.com/admin/api/backups/b.db/download"
        ));
        assert!(saved("data:application/json,%7B%7D"));
        assert!(!saved("https://evil.example.com/file.exe"));
        assert!(!saved("blob:https://evil.example.com/1234"));
        assert!(!saved("file:///tmp/x"));
    }
}
