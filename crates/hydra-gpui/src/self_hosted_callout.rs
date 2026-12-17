//! Fork: the callout under the title bar's self-hosted pill when the
//! launcher and the server don't match in a way that holds features back
//! (`Mismatch::ServerTooOld`, `ServerState::Outdated`: some features stay
//! off until hydra-server is updated; `Mismatch::ClientTooOld`,
//! `ServerState::ClientOutdated`: all of them stay off until Hydra is
//! updated). The small pill alone was easy to miss. Each mismatch gets its
//! title and sentence; when Hydra is too old the first button checks for
//! updates (where this build can), else it opens the settings. A
//! recommended update has no callout (the pill's tooltip and the settings
//! say it).
//!
//! Modeled on the update callout (`update_callout`): it opens by itself
//! under the pill, once per run for each (server URL, server version,
//! mismatches and the versions they name), and not again after it is
//! closed. It never takes the focus. Unlike the update
//! callout it stays open through presses elsewhere (they still do what they
//! were aimed at): it is meant to be hard to ignore. Only Open settings,
//! Later, or Escape once Tab has reached its buttons close it. Open settings goes to the server's settings,
//! Later only closes it. It closes for good when the server is updated,
//! removed or replaced; a server that is only unreachable or unhealthy for a
//! moment closes it too, but it opens again once that server answers as
//! outdated again (unless the person had closed it).
//!
//! Its motion starts at the first frame it draws, so a main window that is
//! hidden (in the tray) shows it, animated, once it comes up.
//!
//! In Big Picture the same alert is a yellow warning card in the window's
//! bottom-right corner, above any toast (`big_picture_alert`), drawn from
//! the same state: one alert per (server URL, server version) and run,
//! wherever the person is. It stays until Later (the controller's Menu
//! button, F2, or a click); leaving Big Picture without it brings the
//! callout back on the main window, and a callout nobody closed shows as
//! the card when Big Picture opens.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, FontWeight, Global, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Render, Size, Styled,
    Subscription, Window, canvas, div, prelude::*, px, svg,
};
use hydra_core::self_hosted::{ServerState, Status};

use crate::self_hosted_text::{alert_sections, client_too_old, is_alert_state};

use crate::assets::icon;
use crate::components::button::{ButtonTheme, button};
use crate::components::menu_surface::{self, Align, Motion};
use crate::theme::{self, hex};

mod big_picture_alert;
pub use big_picture_alert::{big_picture_alert, big_picture_key};

const MIN_WIDTH: f32 = 260.0;
const MAX_WIDTH: f32 = 340.0;
/// Inside the menu box's own 4px inset.
const PADDING: f32 = 10.0;
const TITLE_SIZE: f32 = 13.0;
const TITLE_LINE: f32 = 18.0;
const ICON_SIZE: f32 = 14.0;
const ICON_GAP: f32 = 6.0;
const BODY_SIZE: f32 = 12.0;
const BODY_LINE: f32 = 18.0;
const BODY_COLOR: u32 = 0xa4a7b1;
const TITLE_GAP: f32 = 4.0;
const ACTIONS_GAP: f32 = 12.0;
const BUTTON_GAP: f32 = 8.0;
const SETTINGS_ROUTE: &str = "/settings?tab=self_hosted";

/// The server the alert is about: its URL, the version it reported, and
/// the mismatches that hold features back (`Mismatch::tag`).
type Key = (String, Option<String>, Vec<String>);

thread_local! {
    /// The pill's bounds, from its last frame (window coordinates).
    static ANCHOR: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

/// The pill's place, set by the pill while it paints. A new place redraws
/// an open callout (it opens before the pill has its outdated width).
pub fn set_anchor(bounds: Bounds<Pixels>, cx: &mut App) {
    if ANCHOR.with(|a| a.replace(Some(bounds))) == Some(bounds) {
        return;
    }
    if entity(cx).is_some_and(|e| e.read(cx).open.is_some()) {
        cx.defer(|cx| {
            if let Some(e) = entity(cx) {
                e.update(cx, |_, cx| cx.notify());
            }
        });
    }
}

/// The mismatched server `status` is about; none when nothing holds
/// features back (or there is nothing to say about it).
fn outdated_key(status: &Status) -> Option<Key> {
    if !is_alert_state(status.state) {
        return None;
    }
    let tags: Vec<String> = status
        .mismatches
        .iter()
        .filter(|m| m.is_blocking())
        .map(|m| m.tag())
        .collect();
    if tags.is_empty() {
        return None;
    }
    Some((status.url.clone()?, status.version.clone(), tags))
}

/// The callout's and the card's first button: update Hydra when it is too
/// old for the server and this build can look for updates, else the
/// server's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Primary {
    CheckForUpdates,
    OpenSettings,
}

pub(crate) fn primary(status: &Status, cx: &App) -> Primary {
    if client_too_old(status) && can_check_for_updates(cx) {
        Primary::CheckForUpdates
    } else {
        Primary::OpenSettings
    }
}

/// The primary button's label.
pub(crate) fn primary_label(primary: Primary) -> gpui::SharedString {
    crate::app::tr(match primary {
        Primary::CheckForUpdates => "settings.self_hosted_check_for_updates",
        Primary::OpenSettings => "settings.self_hosted_outdated_open_settings",
    })
}

/// The updater can be asked: this copy only links to its release page, or
/// a release feed is configured (without one the check does nothing).
fn can_check_for_updates(cx: &App) -> bool {
    static FEED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    manual_page(cx)
        || *FEED.get_or_init(|| {
            hydra_update::Config::from_env()
                .is_ok_and(|c| c.feed_url.is_some() || c.releases_feed.is_some())
        })
}

/// The updater found an update this copy can't install itself, with a page.
fn manual_page(cx: &App) -> bool {
    use crate::services::app_update::{Phase, entity};
    entity(cx).is_some_and(|e| matches!(&e.read(cx).phase, Phase::Manual { page: Some(_), .. }))
}

/// Check for updates: the release page when this copy can't update itself,
/// else a check now (the title bar's update indicator shows what it finds).
pub(crate) fn check_for_updates(cx: &mut App) {
    if manual_page(cx) {
        crate::services::app_update::open_release_page(cx);
    } else {
        crate::services::app_update::check(cx);
    }
}

/// The server to alert about now: outdated and not alerted about yet in
/// this run.
fn due(status: &Status, alerted: &[Key]) -> Option<Key> {
    outdated_key(status).filter(|key| !alerted.contains(key))
}

/// What an open callout about `key` does when the status becomes `status`.
#[derive(Debug, PartialEq, Eq)]
enum Follow {
    /// Still the same outdated server: it stays.
    Stay,
    /// The same server, unreachable or unhealthy for now: it closes, and
    /// opens again when that server answers as outdated again.
    CloseForNow,
    /// Updated, removed or another server: it closes for good.
    CloseForGood,
}

fn follow(key: &Key, status: &Status) -> Follow {
    if outdated_key(status).as_ref() == Some(key) {
        return Follow::Stay;
    }
    let passing = matches!(
        status.state,
        ServerState::Offline | ServerState::Degraded | ServerState::Checking
    );
    if passing && status.url.as_ref() == Some(&key.0) {
        Follow::CloseForNow
    } else {
        Follow::CloseForGood
    }
}

struct Open {
    key: Key,
    /// Started at the first frame it draws (the window may be hidden).
    motion: Option<Motion>,
    /// The box's measured size (placement needs it; the first frame hides).
    size: Rc<Cell<Option<Size<Pixels>>>>,
}

pub struct SelfHostedCallout {
    open: Option<Open>,
    /// The servers alerted about this run (by the callout, or by Big
    /// Picture's card: they are the same alert).
    offered: Vec<Key>,
    focus: FocusHandle,
    _observe: Subscription,
}

struct CalloutGlobal(Entity<SelfHostedCallout>);

impl Global for CalloutGlobal {}

/// After `services::self_hosted::install` (it observes the status).
pub fn install(cx: &mut App) {
    let status = crate::services::self_hosted::status(cx);
    let callout = cx.new(|cx| SelfHostedCallout {
        open: None,
        offered: Vec::new(),
        focus: cx.focus_handle(),
        _observe: cx.observe(&status, |c: &mut SelfHostedCallout, _, cx| c.sync(cx)),
    });
    cx.set_global(CalloutGlobal(callout));
}

/// The callout is open (and not closing): the pill drops its tooltip and
/// looks pressed.
pub fn is_open(cx: &App) -> bool {
    entity(cx).is_some_and(|e| {
        e.read(cx)
            .open
            .as_ref()
            .is_some_and(|o| !o.motion.as_ref().is_some_and(Motion::closing))
    })
}

/// The layer the shell draws at window level.
pub fn entity(cx: &App) -> Option<Entity<SelfHostedCallout>> {
    cx.try_global::<CalloutGlobal>().map(|g| g.0.clone())
}

impl SelfHostedCallout {
    /// Follows the server's status: closes what no longer applies, or opens
    /// for a newly outdated server (the callout on the main window, the card
    /// in Big Picture: both draw this one alert).
    fn sync(&mut self, cx: &mut Context<Self>) {
        let status = crate::services::self_hosted::status(cx)
            .read(cx)
            .status
            .clone();
        if let Some(open) = &self.open {
            match follow(&open.key, &status) {
                Follow::Stay => {}
                Follow::CloseForNow => {
                    // closed by the person: they have seen it
                    if !open.motion.as_ref().is_some_and(Motion::closing) {
                        let key = open.key.clone();
                        self.offered.retain(|k| *k != key);
                    }
                    self.open = None;
                }
                Follow::CloseForGood => self.open = None,
            }
        }
        if self.open.is_none()
            && let Some(key) = due(&status, &self.offered)
        {
            self.offered.push(key.clone());
            self.open = Some(Open {
                key,
                motion: None,
                size: Rc::new(Cell::new(None)),
            });
        }
        cx.notify();
        redraw_big_picture(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        match open.motion.as_mut() {
            Some(motion) if motion.closing() => return,
            Some(motion) if !theme::reduced_motion() => motion.close(Instant::now()),
            _ => self.open = None,
        }
        cx.notify();
        redraw_big_picture(cx);
    }

    /// Big Picture's Later: gone at once (the main window is hidden, so no
    /// motion plays).
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            cx.notify();
            redraw_big_picture(cx);
        }
    }
}

/// Big Picture draws the card from this state: its root redraws.
fn redraw_big_picture(cx: &mut App) {
    if let Some(root) = crate::big_picture::root() {
        cx.defer(move |cx| root.update(cx, |_, cx| cx.notify()));
    }
}

impl Render for SelfHostedCallout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if self
            .open
            .as_ref()
            .and_then(|o| o.motion.as_ref())
            .is_some_and(|m| m.finished(now))
        {
            self.open = None;
        }
        let status = crate::services::self_hosted::status(cx)
            .read(cx)
            .status
            .clone();
        let (Some(open), Some(anchor)) = (self.open.as_mut(), ANCHOR.with(Cell::get)) else {
            return div().into_any_element();
        };
        // the first frame it draws: the window is on screen now
        let motion = *open.motion.get_or_insert_with(|| {
            if theme::reduced_motion() {
                Motion::shown()
            } else {
                Motion::opening(now)
            }
        });
        let closing = motion.closing();
        let t = motion.value(now);
        if motion.running(now) {
            window.request_animation_frame();
        }
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let size = open.size.get();
        let measured = size.is_some();
        let (mw, mh) = size.map_or((MIN_WIDTH, 0.0), |s| {
            (f32::from(s.width), f32::from(s.height))
        });
        // the pill sits at the title bar's right end
        let place = menu_surface::below_trigger(anchor, mw, mh, Align::End, vw, vh);
        let size_cell = open.size.clone();

        let sections = alert_sections(&status, false);
        let first = primary(&status, cx);
        let settings = button("self-hosted-callout-settings", ButtonTheme::Primary)
            .small(true)
            .label(primary_label(first))
            .on_click(cx.listener(move |c: &mut SelfHostedCallout, _, _, cx| {
                c.close(cx);
                match first {
                    Primary::CheckForUpdates => cx.defer(check_for_updates),
                    Primary::OpenSettings => {
                        cx.defer(|cx| crate::shell::navigate(SETTINGS_ROUTE, cx))
                    }
                }
            }));
        let later = button("self-hosted-callout-later", ButtonTheme::Outline)
            .small(true)
            .label(crate::app::tr("settings.self_hosted_outdated_later"))
            .on_click(cx.listener(|c: &mut SelfHostedCallout, _, _, cx| c.close(cx)));

        let text = |s| {
            div()
                .text_size(px(BODY_SIZE))
                .line_height(px(BODY_LINE))
                .text_color(hex(BODY_COLOR))
                .child(s)
        };
        let content = div()
            .flex()
            .flex_col()
            .gap(px(ACTIONS_GAP))
            .p(px(PADDING))
            // each mismatch: its title and sentence
            .children(sections.into_iter().map(|(title, body)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(TITLE_GAP))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ICON_GAP))
                            .child(
                                svg()
                                    .flex_none()
                                    .path(icon("alert-fill-14"))
                                    .size(px(ICON_SIZE))
                                    .text_color(hex(theme::WARNING)),
                            )
                            .child(
                                div()
                                    .text_size(px(TITLE_SIZE))
                                    .line_height(px(TITLE_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hex(theme::MUTED))
                                    .child(title),
                            ),
                    )
                    .child(text(body))
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(BUTTON_GAP))
                    .child(settings)
                    .child(later),
            );

        let callout = menu_surface::surface(
            "self-hosted-callout",
            if measured { t } else { 0.0 },
            closing,
            place.origin,
        )
        // a warning-yellow frame in place of the menu's faint white one
        .border_color(hex(theme::WARNING))
        .absolute()
        .left(px(place.x))
        .top(px(place.y))
        .min_w(px(MIN_WIDTH))
        .max_w(px(MAX_WIDTH.min(vw - 2.0 * menu_surface::MARGIN)))
        .when(!closing, |d| {
            d.occlude()
                .track_focus(&self.focus)
                .on_key_down(
                    cx.listener(|c: &mut SelfHostedCallout, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            c.close(cx);
                            cx.stop_propagation();
                        }
                    }),
                )
                // a press elsewhere goes where it was aimed but leaves the
                // callout open: only its buttons (or Escape) close it
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        })
        .child(content)
        .child(
            canvas(
                move |b, _, _| {
                    if size_cell.get() != Some(b.size) {
                        size_cell.set(Some(b.size));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        if !measured {
            // placed once its size is known (the next frame)
            window.request_animation_frame();
            cx.notify();
        }
        div()
            .id("self-hosted-callout-layer")
            .absolute()
            .inset_0()
            .child(callout)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_core::self_hosted::Mismatch;

    fn too_old(outdated: &[&str]) -> Vec<Mismatch> {
        if outdated.is_empty() {
            return Vec::new();
        }
        vec![Mismatch::ServerTooOld {
            features: outdated.iter().map(|f| f.to_string()).collect(),
            server_version_needed: "5.0.2".into(),
        }]
    }

    fn status(state: ServerState, version: Option<&str>, outdated: &[&str]) -> Status {
        Status {
            url: Some("https://saves.example".into()),
            state,
            version: version.map(Into::into),
            mismatches: too_old(outdated),
            ..Status::disabled()
        }
    }

    fn key(version: Option<&str>) -> Key {
        (
            "https://saves.example".into(),
            version.map(Into::into),
            vec!["server-too-old:5.0.2".into()],
        )
    }

    #[test]
    fn only_an_outdated_server_with_something_to_say_is_due() {
        let outdated = status(ServerState::Outdated, Some("4.4.0"), &["souvenirs"]);
        assert_eq!(due(&outdated, &[]), Some(key(Some("4.4.0"))));
        for state in [
            ServerState::Online,
            ServerState::Checking,
            ServerState::Degraded,
            ServerState::Offline,
            ServerState::Disabled,
        ] {
            assert_eq!(
                due(&status(state, Some("4.4.0"), &["souvenirs"]), &[]),
                None
            );
        }
        // nothing named as too old: nothing to say
        assert_eq!(
            due(&status(ServerState::Outdated, Some("4.4.0"), &[]), &[]),
            None
        );
        // no URL: no server to talk about
        let mut no_url = outdated.clone();
        no_url.url = None;
        assert_eq!(due(&no_url, &[]), None);
    }

    #[test]
    fn a_launcher_too_old_is_due_a_recommendation_is_not() {
        let mut client = status(ServerState::ClientOutdated, Some("5.1.0"), &[]);
        client.mismatches = vec![Mismatch::ClientTooOld {
            minimum: "5.0.3".into(),
        }];
        let k = due(&client, &[]).unwrap();
        assert_eq!(k.2, vec!["client-too-old:5.0.3".to_string()]);
        // the server raises its minimum: a new alert
        let mut raised = client.clone();
        raised.mismatches = vec![Mismatch::ClientTooOld {
            minimum: "5.0.4".into(),
        }];
        assert_eq!(follow(&k, &raised), Follow::CloseForGood);
        assert!(due(&raised, std::slice::from_ref(&k)).is_some());
        // both: one alert naming both
        let mut both = status(ServerState::ClientOutdated, Some("4.4.0"), &["souvenirs"]);
        both.mismatches.push(Mismatch::ClientTooOld {
            minimum: "5.0.3".into(),
        });
        assert_eq!(due(&both, &[]).unwrap().2.len(), 2);
        // a recommendation alone: no callout
        let mut note = status(ServerState::Online, Some("5.1.0"), &[]);
        note.mismatches = vec![Mismatch::ClientUpdateRecommended {
            recommended: "5.1.0".into(),
        }];
        assert_eq!(due(&note, &[]), None);
    }

    #[test]
    fn it_alerts_once_per_server_and_version() {
        let mut alerted = Vec::new();
        let old = status(ServerState::Outdated, Some("4.4.0"), &["souvenirs"]);
        let first = due(&old, &alerted).unwrap();
        alerted.push(first);
        // every probe after that confirms the same server
        assert_eq!(due(&old, &alerted), None);
        // offline a moment, then outdated again: still the same server
        assert_eq!(
            due(&status(ServerState::Offline, Some("4.4.0"), &[]), &alerted),
            None
        );
        assert_eq!(due(&old, &alerted), None);
        // another version, still too old: a new alert
        let other = status(ServerState::Outdated, Some("4.5.0"), &["souvenirs"]);
        let second = due(&other, &alerted).unwrap();
        assert_eq!(second, key(Some("4.5.0")));
        alerted.push(second);
        // back to the first: already alerted about
        assert_eq!(due(&old, &alerted), None);
        // a server that names no version is its own key
        let unknown = status(ServerState::Outdated, None, &["souvenirs"]);
        assert_eq!(due(&unknown, &alerted), Some(key(None)));
        // another server at the same version
        let mut elsewhere = old.clone();
        elsewhere.url = Some("https://other.example".into());
        assert_eq!(
            due(&elsewhere, &alerted),
            Some((
                "https://other.example".into(),
                Some("4.4.0".into()),
                vec!["server-too-old:5.0.2".into()]
            ))
        );
    }

    #[test]
    fn a_passing_outage_closes_it_for_now_an_update_for_good() {
        let k = key(Some("4.4.0"));
        let old = status(ServerState::Outdated, Some("4.4.0"), &["souvenirs"]);
        assert_eq!(follow(&k, &old), Follow::Stay);
        for state in [
            ServerState::Offline,
            ServerState::Degraded,
            ServerState::Checking,
        ] {
            assert_eq!(follow(&k, &status(state, None, &[])), Follow::CloseForNow);
        }
        // updated, removed, or another version or server
        assert_eq!(
            follow(&k, &status(ServerState::Online, Some("5.0.2"), &[])),
            Follow::CloseForGood
        );
        assert_eq!(
            follow(&k, &status(ServerState::Disabled, None, &[])),
            Follow::CloseForGood
        );
        assert_eq!(
            follow(
                &k,
                &status(ServerState::Outdated, Some("4.5.0"), &["souvenirs"])
            ),
            Follow::CloseForGood
        );
        let mut elsewhere = status(ServerState::Offline, None, &[]);
        elsewhere.url = Some("https://other.example".into());
        assert_eq!(follow(&k, &elsewhere), Follow::CloseForGood);
    }

    #[test]
    fn it_opens_again_after_an_outage_it_was_not_closed_in() {
        // what sync does with the list, for a callout nobody closed
        let mut offered = Vec::new();
        let old = status(ServerState::Outdated, Some("4.4.0"), &["souvenirs"]);
        let k = due(&old, &offered).unwrap();
        offered.push(k.clone());
        let offline = status(ServerState::Offline, None, &[]);
        assert_eq!(follow(&k, &offline), Follow::CloseForNow);
        offered.retain(|o| *o != k);
        assert_eq!(due(&offline, &offered), None);
        // back as outdated: it opens again
        assert_eq!(due(&old, &offered), Some(k));
    }
}
