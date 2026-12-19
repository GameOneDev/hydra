//! Fork: the self-hosted server's admin panel, for a Hydra account the
//! server lists as an admin (capability `admin-panel`).
//!
//! - The role: asked after every fetch of the user ([`refresh`], from
//!   `app::reload_user_then`) and when the server starts offering the
//!   panel; kept on [`SelfHostedStatus::admin`]. Signing out, another
//!   server or account, a server that stops offering the panel, or the
//!   server's no (`{"admin": false}`, 401, 403) clear it and close the
//!   window; a check that fails (down, timeout, 5xx) changes nothing, so
//!   it never grants the role nor tears down an open panel (and never
//!   signs the user out).
//! - The window: "Open admin panel" asks the server for a one-time sign-in
//!   link (`hydra_core::self_hosted::admin::open_session`, on a worker) and
//!   opens it in a window of its own (a webview_host.rs host, 1280x820,
//!   resizable) with an incognito profile, so the panel's cookie never
//!   reaches the shared WebView2/WebKitGTK profile and is gone with the
//!   window. A second press asks for a fresh link too and loads it in the
//!   open window, bringing it forward: a panel whose session ended
//!   (revoked, expired, signed out of, or a link that expired before the
//!   webview loaded it) tells the user to reopen it from Hydra, and this is
//!   how. The window closes when the role goes (sign-out, another server
//!   or account, removed as admin).
//! - The page: the server's origin stays in the window; its signed storage
//!   links and other sites open in the system browser
//!   (`admin::navigation` / `admin::new_window`). The panel's downloads
//!   (`window.open` on `/admin/api/.../download`) need its cookie, so they
//!   load in the window itself; files it saves (backups, the JSON exports)
//!   go to the Downloads folder.
//!
//! Big Picture has no webview: it has no entry.
//!
//! [`SelfHostedStatus::admin`]: super::self_hosted::SelfHostedStatus::admin

use std::cell::{Cell, RefCell};

use gpui::App;
use hydra_core::self_hosted::{
    self,
    admin::{self, Navigation, NewWindow, OpenError},
};

use super::self_hosted::{ServerChange, status};
use super::webview_host::{self, Host, Spec};
use crate::app::{self, tr, tr_with};
use crate::components::toast;
use crate::ui_thread;

const WIDTH: f64 = 1280.0;
const HEIGHT: f64 = 820.0;

/// The open window: who and which server it's for.
struct Panel {
    /// Tells this window's late callbacks from a newer one's.
    id: u64,
    /// `None` while the webview is being made.
    host: Option<Host>,
    url: String,
    user_id: String,
}

thread_local! {
    /// UI thread only.
    static OPEN: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
    /// The role check in flight: an older answer is dropped.
    static CHECK: Cell<u64> = const { Cell::new(0) };
    /// A sign-in link is being asked for.
    static OPENING: Cell<bool> = const { Cell::new(false) };
}

/// The configured server and the signed-in account, as the role belongs
/// to them.
fn owner() -> Option<(String, String)> {
    let url = self_hosted::url()?;
    let user_id = app::api().auth_context()?.user_id;
    (!user_id.is_empty()).then_some((url, user_id))
}

/// A sign-in link is being asked for (the button waits).
pub fn opening() -> bool {
    OPENING.with(Cell::get)
}

fn set_opening(opening: bool, cx: &mut App) {
    OPENING.with(|o| o.set(opening));
    status(cx).update(cx, |_, cx| cx.notify());
}

/// The account's role on the server now; losing it closes the window.
fn set_admin(admin: bool, cx: &mut App) {
    if !admin {
        close(cx);
    }
    status(cx).update(cx, |model, cx| {
        if model.admin != admin {
            model.admin = admin;
            cx.notify();
        }
    });
}

/// Asks the server (on a worker) whether the signed-in account is one of
/// its admins. Without a server or signed out it's false at once.
pub fn refresh(cx: &mut App) {
    let check = CHECK.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let Some(asked) = owner() else {
        return set_admin(false, cx);
    };
    // the window of another account or server goes at once
    let stale = OPEN.with(|o| {
        o.borrow().as_ref().is_some_and(|panel| {
            (panel.url.as_str(), panel.user_id.as_str()) != (&asked.0, &asked.1)
        })
    });
    if stale {
        close(cx);
    }
    let api = app::api();
    ui_thread::spawn(
        "self-hosted-admin-role",
        move || admin::is_admin(&api),
        move |admin, cx| {
            // a newer check, or the server or account changed meanwhile
            if CHECK.with(Cell::get) != check || owner().as_ref() != Some(&asked) {
                return;
            }
            // `None`: the server couldn't be asked (down, a timeout, a
            // 5xx): keep the role and the window as they were
            if let Some(admin) = admin {
                set_admin(admin, cx);
            }
        },
    );
}

/// Signed out: no role, no window.
pub fn signed_out(cx: &mut App) {
    CHECK.with(|c| c.set(c.get() + 1));
    set_admin(false, cx);
}

/// Another server, or the panel offered or gone (`on_server_change`).
pub fn on_server_change(change: &ServerChange, cx: &mut App) {
    if change.url_changed || change.gone.contains(admin::FEATURE) {
        CHECK.with(|c| c.set(c.get() + 1));
        set_admin(false, cx);
    }
    if change.appeared(admin::FEATURE) && app::api().is_logged_in() {
        refresh(cx);
    }
}

/// Closes the window (its incognito profile goes with it).
pub fn close(cx: &mut App) {
    if let Some(Panel {
        host: Some(host), ..
    }) = OPEN.with(|o| o.borrow_mut().take())
    {
        host.close(cx);
    }
}

/// The window's title: the panel and the server's host.
fn title(url: &str) -> String {
    let server = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| {
            let host = u.host_str()?.to_string();
            Some(match u.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| url.to_string());
    tr_with(
        "settings.self_hosted_admin_panel_window",
        &[("server", server.into())],
    )
    .to_string()
}

/// "Open admin panel": asks the server for a sign-in link and opens it, in
/// the open window when there is one (a fresh session for a panel whose
/// own ended), else in a new one.
pub fn open(cx: &mut App) {
    // a window being made, or a link being asked for: the press is taken
    let making = OPEN.with(|o| o.borrow().as_ref().is_some_and(|p| p.host.is_none()));
    if making || opening() {
        return;
    }
    let Some(asked) = owner() else {
        return toast::error(tr("settings.self_hosted_admin_panel_failed"), cx);
    };
    // a window still open for another server or account goes
    let stale = OPEN.with(|o| {
        o.borrow()
            .as_ref()
            .is_some_and(|panel| (&panel.url, &panel.user_id) != (&asked.0, &asked.1))
    });
    if stale {
        close(cx);
    }
    set_opening(true, cx);
    let api = app::api();
    ui_thread::spawn(
        "self-hosted-admin-session",
        move || admin::open_session(&api),
        move |result, cx| {
            set_opening(false, cx);
            // the server or the account changed meanwhile
            if owner().as_ref() != Some(&asked) {
                return;
            }
            match result {
                Ok(link) => {
                    if !reload(&link, &asked, cx) {
                        show(link, asked, cx);
                    }
                }
                Err(OpenError::NotAdmin) => {
                    set_admin(false, cx);
                    toast::error(tr("settings.self_hosted_admin_panel_not_admin"), cx);
                }
                Err(error) => {
                    log::warn!("self-hosted: couldn't open the admin panel: {error}");
                    present(cx);
                    toast::error_with(
                        tr("settings.self_hosted_admin_panel_failed"),
                        error.to_string(),
                        toast::DEFAULT_MS,
                        cx,
                    );
                }
            }
        },
    );
}

/// Loads the sign-in link `link` in the window open for `owner` and brings
/// it forward; false without one (none, still being made, or another
/// server's or account's).
fn reload(link: &str, owner: &(String, String), cx: &mut App) -> bool {
    OPEN.with(|o| match o.borrow().as_ref() {
        Some(Panel {
            host: Some(host),
            url,
            user_id,
            ..
        }) if (url, user_id) == (&owner.0, &owner.1) => {
            if let Err(error) = host.webview.load_url(link) {
                log::warn!("self-hosted: the admin panel's new session didn't load: {error}");
            }
            host.present(cx);
            true
        }
        _ => false,
    })
}

/// Brings the open window (if any) forward.
fn present(cx: &mut App) {
    OPEN.with(|o| {
        if let Some(Panel {
            host: Some(host), ..
        }) = o.borrow().as_ref()
        {
            host.present(cx);
        }
    });
}

/// Loads `url` (one of the panel's downloads) in the open window.
fn load_here(id: u64, url: String) {
    OPEN.with(|o| {
        if let Some(Panel {
            id: open,
            host: Some(host),
            ..
        }) = o.borrow().as_ref()
            && *open == id
            && let Err(error) = host.webview.load_url(&url)
        {
            log::warn!("self-hosted: the admin panel's download didn't load: {error}");
        }
    });
}

/// A download the window finished (or failed).
fn downloaded(path: Option<std::path::PathBuf>, success: bool, cx: &mut App) {
    if success {
        let file = path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        toast::show(
            toast::Kind::Success,
            tr("settings.self_hosted_admin_panel_downloaded"),
            Some(file.into()),
            toast::DEFAULT_MS,
            cx,
        );
    } else {
        toast::error(tr("settings.self_hosted_admin_panel_download_failed"), cx);
    }
}

/// Opens the window on the sign-in link `link` for `owner`.
fn show(link: String, owner: (String, String), cx: &mut App) {
    let Some(origin) = admin::origin_of(&owner.0) else {
        return toast::error(tr("settings.self_hosted_admin_panel_failed"), cx);
    };
    let id = NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let title = title(&owner.0);
    OPEN.with(|o| {
        *o.borrow_mut() = Some(Panel {
            id,
            host: None,
            url: owner.0,
            user_id: owner.1,
        })
    });
    let spec = Spec {
        title,
        size: (WIDTH, HEIGHT),
        hidden: false,
        overlay: false,
        screen: None,
        surface: "server_admin",
        // a throwaway profile: the builder asks for incognito (as the Epic
        // sign-in does)
        #[cfg(not(target_os = "linux"))]
        profile: hydra_db::paths::native_user_data().map(|d| d.join("WebView2")),
        #[cfg(target_os = "linux")]
        profile: None,
        // the user closed it
        on_closed: Some(Box::new(move |_| {
            OPEN.with(|o| {
                let mut open = o.borrow_mut();
                if open.as_ref().is_some_and(|panel| panel.id == id) {
                    open.take();
                }
            });
        })),
    };
    let (nav_origin, popup_origin, download_origin) =
        (origin.clone(), origin.clone(), origin.clone());
    webview_host::create(
        spec,
        Box::new(move |builder| {
            builder
                .with_url(link.as_str())
                .with_incognito(true)
                .with_devtools(false)
                .with_navigation_handler(move |url: String| {
                    match admin::navigation(&nav_origin, &url) {
                        Navigation::Allow => true,
                        Navigation::External => {
                            crate::services::checkout::open_external(&url);
                            false
                        }
                        Navigation::Deny => false,
                    }
                })
                .with_new_window_req_handler(move |url: String, _features| {
                    match admin::new_window(&popup_origin, &url) {
                        NewWindow::Here => ui_thread::invoke(move |_| load_here(id, url)),
                        NewWindow::External => crate::services::checkout::open_external(&url),
                        NewWindow::Deny => {}
                    }
                    wry::NewWindowResponse::Deny
                })
                // to the Downloads folder (the default path), only the
                // server's own files and the panel's exports
                .with_download_started_handler(move |url: String, _path| {
                    admin::download_allowed(&download_origin, &url)
                })
                .with_download_completed_handler(|_url, path, success| {
                    ui_thread::invoke(move |cx| downloaded(path, success, cx));
                })
        }),
        cx,
        move |result, cx| match result {
            Ok(host) => {
                let mut host = Some(host);
                OPEN.with(|o| {
                    if let Some(panel) = o.borrow_mut().as_mut().filter(|panel| panel.id == id) {
                        panel.host = host.take();
                    }
                });
                // closed (sign-out, another server) while it opened
                if let Some(host) = host {
                    host.close(cx);
                }
            }
            Err(error) => {
                log::error!("self-hosted admin panel webview: {error}");
                OPEN.with(|o| {
                    let mut open = o.borrow_mut();
                    if open.as_ref().is_some_and(|panel| panel.id == id) {
                        open.take();
                    }
                });
                toast::error_with(
                    tr("settings.self_hosted_admin_panel_failed"),
                    error,
                    toast::DEFAULT_MS,
                    cx,
                );
            }
        },
    );
}
