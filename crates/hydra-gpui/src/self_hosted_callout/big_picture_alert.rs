//! Fork: Big Picture's copy of the version mismatch alert (the server too
//! old, this launcher too old, or both: a title and a sentence each), a
//! yellow warning
//! card in the bottom-right corner, where Big Picture's toasts appear: a
//! shown toast keeps its place at the bottom and the card stacks above it
//! (a toast never replaces it, and neither covers the other).
//!
//! It is drawn from the callout's state (`SelfHostedCallout::open`) and has
//! no timeout: only Later (or Open settings) closes it. It is drawn in the
//! content column, under the header, the page modals and the sidebar's
//! drawer, and it is short (a title and one sentence) and kept between the
//! header and the toast's place.
//!
//! It takes no focus and adds no navigation layer, so the pages keep the
//! pad and the keyboard. Its two buttons are screen actions on the two
//! buttons no page uses, Menu for Later and View for Open settings, and
//! keys (F2 and F3, from `nav::input::key_down`); each button shows its pad
//! glyph and its key. When this launcher is too old the View button checks
//! for updates instead (`super::primary`). They only work while the app's own layer is active
//! (a modal or the on-screen keyboard keeps its buttons). Outside gamepad
//! mode a click works too.

use gpui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, linear_color_stop, linear_gradient,
    prelude::*, px,
};
use hydra_bp_nav::screen_actions::{ScreenActionDefinition, ScreenActions};

use crate::big_picture::components::{css, icon};
use crate::big_picture::nav::{self, Handler, layout as ids};
use crate::big_picture::theme::{self, black, rgba8, white};

/// The toast's card width.
const CARD_WIDTH: f32 = 512.;
const SETTINGS_ROUTE: &str = "/settings?tab=integrations";
const SCREEN_ACTIONS: &str = "self-hosted-outdated-alert";
/// The keyboard's Later and Open settings.
const LATER_KEY: &str = "f2";
const SETTINGS_KEY: &str = "f3";
/// The toast container's probe (`components::toast::CONTAINER_PROBE`).
const TOAST_PROBE: &str = "big-picture-toast-host__toast";
/// The toast's height when its probe has no box yet.
const TOAST_RESERVE: f32 = 88.;

/// The card is up (open, not closing).
fn shown(cx: &App) -> bool {
    super::is_open(cx)
}

/// The app's own layer is active: no modal or on-screen keyboard has the
/// buttons.
fn bound() -> bool {
    nav::active_layer_id().as_deref() == Some(ids::BIG_PICTURE_APP_LAYER_ID)
}

/// Later: the alert closes for this run.
fn later(cx: &mut App) {
    if let Some(e) = super::entity(cx) {
        e.update(cx, |c, cx| c.dismiss(cx));
    }
}

/// The primary button: the alert closes, then Big Picture shows the
/// self-hosted server's section (the Integrations tab's last), or the
/// updater looks for a new Hydra.
fn open_settings(cx: &mut App) {
    let status = crate::services::self_hosted::status(cx)
        .read(cx)
        .status
        .clone();
    let first = super::primary(&status, cx);
    later(cx);
    match first {
        super::Primary::CheckForUpdates => super::check_for_updates(cx),
        super::Primary::OpenSettings => {
            crate::big_picture::navigate(SETTINGS_ROUTE, cx);
        }
    }
}

/// The keyboard's Later (F2) and Open settings (F3), from Big Picture's key
/// handling (outside text fields): true when the key was the card's.
pub fn big_picture_key(key: &str, held: bool, cx: &mut App) -> bool {
    if held || !(key == LATER_KEY || key == SETTINGS_KEY) || !shown(cx) || !bound() {
        return false;
    }
    if key == LATER_KEY {
        later(cx);
    } else {
        open_settings(cx);
    }
    true
}

/// A key's cap, beside the pad's glyph.
fn key_cap(label: &'static str) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(18.))
        .min_w(px(18.))
        .px(px(4.))
        .rounded(px(3.))
        .border_1()
        .border_color(white(0.4))
        .text_color(white(0.8))
        .text_size(px(11.))
        .line_height(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

/// The card while the alert is open; `None` otherwise. Called from Big
/// Picture's root render, in the content column (its screen actions are
/// declared in that frame). `toast_shown`: a toast is up, the card goes
/// above it.
pub fn big_picture_alert(
    toast_shown: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    if !shown(cx) {
        return None;
    }

    // the pad's buttons, while no modal has its own
    let bound = bound();
    if bound {
        let mut actions = ScreenActions::default();
        actions.press.start = Some(ScreenActionDefinition::Handler(Handler::new(|_, cx| {
            later(cx)
        })));
        actions.press.select = Some(ScreenActionDefinition::Handler(Handler::new(|_, cx| {
            open_settings(cx)
        })));
        nav::screen_actions(SCREEN_ACTIONS, actions);
    }
    // a click, outside gamepad mode and while no modal is over the card
    let pointer = bound && nav::pointer_events();
    let gamepad = !nav::pointer_events();

    // above a shown toast (its box from the last frame), else in its place
    let viewport_h = f32::from(window.viewport_size().height);
    let bottom = if toast_shown {
        let toast_top = crate::big_picture::components::fx::bounds(TOAST_PROBE)
            .map(|b| f32::from(b.origin.y))
            .filter(|top| *top < viewport_h)
            .unwrap_or(viewport_h - theme::spacing(6.) - TOAST_RESERVE);
        viewport_h - toast_top + theme::spacing(3.)
    } else {
        theme::spacing(6.)
    };
    let warning = theme::alert();

    let status = crate::services::self_hosted::status(cx)
        .read(cx)
        .status
        .clone();
    // short and fixed: each names the version needed
    let sections = crate::self_hosted_text::alert_sections(&status, true);
    let primary_label = super::primary_label(super::primary(&status, cx));

    let media = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(56.))
        .rounded(px(6.))
        .bg(theme::with_alpha(warning, 0.12))
        .child(icon("warning-circle-fill", 32., warning));
    let text = div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(4.))
        .flex_1()
        .min_w_0()
        .children(sections.into_iter().map(|(title, body)| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_color(warning)
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::BOLD)
                        .child(title),
                )
                // no line clamp: the version needed stays readable
                .child(
                    div()
                        .text_color(theme::text())
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .opacity(0.65)
                        .child(body),
                )
        }));

    let button = |id: &'static str,
                  label: SharedString,
                  glyph: &'static str,
                  key: &'static str,
                  run: fn(&mut App)| {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(36.))
            .px(px(14.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::secondary_border())
            .bg(theme::secondary())
            .text_color(theme::text())
            .text_size(px(14.))
            .line_height(px(16.59))
            .transitions(|t| t.bg(css(250, crate::theme::ease_in_out)))
            .child(label)
            .when(bound && gamepad, |d| d.child(icon(glyph, 18., white(1.))))
            .when(bound, |d| d.child(key_cap(key)))
            .when(pointer, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::secondary_hover()))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        run(cx);
                    })
            })
    };
    let actions = div()
        .flex()
        .flex_none()
        .flex_wrap()
        .justify_end()
        .gap(px(8.))
        .child(button(
            "self-hosted-alert-settings",
            primary_label,
            "xbox-button-view",
            "F3",
            open_settings,
        ))
        .child(button(
            "self-hosted-alert-later",
            crate::app::tr("settings.self_hosted_outdated_later"),
            "xbox-button-menu",
            "F2",
            later,
        ));

    let card = div()
        .id("self-hosted-outdated-alert")
        .grayscale_text()
        .occlude()
        .relative()
        .flex()
        .flex_col()
        .w(px(CARD_WIDTH))
        .max_w_full()
        .max_h_full()
        .overflow_hidden()
        .rounded(px(theme::spacing(3.)))
        .border_1()
        .border_color(warning)
        .bg(rgba8(14, 14, 14, 1.))
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(4.), black(0.25)).blur_radius(px(8. / 2.)),
        ])
        // the warning's accent, from the top-left corner
        .child(div().absolute().inset_0().bg(linear_gradient(
            135.,
            linear_color_stop(theme::with_alpha(warning, 0.12), 0.),
            linear_color_stop(theme::with_alpha(warning, 0.), 0.6),
        )))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .min_h_0()
                .gap(px(12.))
                .p(px(16.))
                .child(
                    // on a short window the text gives way, not the buttons
                    div()
                        .flex()
                        .flex_shrink(1.)
                        .min_h_0()
                        .overflow_hidden()
                        .items_center()
                        .gap(px(16.))
                        .child(media)
                        .child(div().flex_none().w(px(1.)).h(px(40.)).bg(white(0.16)))
                        .child(text),
                )
                .child(actions),
        );
    // the column's bottom-right corner, between the header and the toast;
    // the same inset on both sides keeps a narrow window's card off the
    // sidebar
    Some(
        div()
            .absolute()
            .left(px(theme::spacing(6.)))
            .right(px(theme::spacing(6.)))
            .top(px(theme::HEADER_HEIGHT + theme::spacing(2.)))
            .bottom(px(bottom))
            .flex()
            .flex_col()
            .justify_end()
            .items_end()
            .child(card)
            .into_any_element(),
    )
}
