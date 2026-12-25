//! Fork: the self-hosted server section (the last of the Integrations tab:
//! a tab of its own wouldn't fit the tab row), Big Picture's take on the
//! desktop settings category (`pages/settings/self_hosted.rs`): the server URL
//! (typed with the virtual keyboard), Test connection, Save (applied at
//! once), the monitor's status, Check again and Remove server. The
//! sentences and their severity are the desktop's (`self_hosted_text`).

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, Subscription,
    Window, div, px,
};
use hydra_bp_nav::{FocusDirection, FocusOverrideTarget, FocusOverrides};
use hydra_core::self_hosted::{self, probe::Probe};

use super::integrations::settings_toast;
use super::section::{settings_section, text};
use crate::app::tr;
use crate::big_picture::app::BigPicture;
use crate::big_picture::components::button::{Button, Variant};
use crate::big_picture::components::input::{Input, InputExtras, InputField, InputState};
use crate::big_picture::nav::{self, Handler, elements::Group};
use crate::big_picture::theme;
use crate::self_hosted_text::{Severity, details, mismatch_lines, status_line, test_line};

pub const URL_INPUT: &str = "self-hosted-url-input";
const TEST: &str = "self-hosted-test";
const SAVE: &str = "self-hosted-save";
const CHECK_AGAIN: &str = "self-hosted-check-again";
const REMOVE: &str = "self-hosted-remove";

/// The section's state while the Integrations tab is mounted.
#[derive(Default)]
pub struct SelfHostedState {
    /// The URL field, made when the tab mounts (holding the saved URL).
    pub input: Option<InputState>,
    /// A test runs.
    pub testing: bool,
    /// The last test, and the text it tested (an edit drops it).
    pub test: Option<(String, Probe)>,
    /// The text last refused as a URL.
    pub invalid: Option<String>,
    /// The monitor's answers redraw the tab.
    pub watch: Option<Subscription>,
}

/// The Integrations tab mounted: the field and the status subscription.
pub fn mount(state: &mut SelfHostedState, cx: &mut Context<BigPicture>) {
    if state.input.is_some() {
        return;
    }
    let input = InputState::new(cx);
    input.set_value(&saved_url(), cx);
    state.input = Some(input);
    let status = crate::services::self_hosted::status(cx);
    state.watch = Some(cx.observe(&status, |_, _, cx| cx.notify()));
}

fn saved_url() -> String {
    self_hosted::url().unwrap_or_default()
}

fn color(severity: Severity) -> gpui::Rgba {
    match severity {
        Severity::Muted => theme::white(0.6),
        Severity::Success => crate::theme::hex(0x3ec27a),
        Severity::Warning => crate::theme::hex(0xf5b84b),
        Severity::Danger => crate::theme::hex(0xff7373),
    }
}

fn with_state(cx: &mut App, f: impl FnOnce(&mut SelfHostedState)) {
    if let Some(root) = crate::big_picture::root() {
        root.update(cx, |root, cx| {
            f(&mut root.pages.settings.self_hosted);
            cx.notify();
        });
    }
}

fn test(url: String, cx: &mut App) {
    with_state(cx, |state| {
        state.testing = true;
        state.test = None;
    });
    let tested = url.clone();
    crate::ui_thread::spawn(
        "bp-self-hosted-test",
        move || self_hosted::test_url(&url),
        move |probe, cx| {
            with_state(cx, |state| {
                state.testing = false;
                if probe.error.as_deref() == Some("INVALID_URL") {
                    state.invalid = Some(tested.clone());
                } else {
                    state.test = Some((tested, probe));
                }
            })
        },
    );
}

/// Saves the URL (blank removes the server) and applies it at once. From a
/// button (`window`), the focus then moves to what stays: Check again, or
/// the URL field once the server is removed (the button itself turns
/// disabled or goes, which would drop the focus to the region's start).
fn save(url: Option<String>, window: Option<&mut Window>, cx: &mut App) {
    use crate::big_picture::components::toast;
    let removing = url.as_deref().is_none_or(|u| u.trim().is_empty());
    match self_hosted::set_url(&crate::app::db(), url.as_deref()) {
        Ok(saved) => {
            let text = saved.unwrap_or_default();
            if let Some(root) = crate::big_picture::root() {
                root.update(cx, |root, cx| {
                    let state = &mut root.pages.settings.self_hosted;
                    state.test = None;
                    state.invalid = None;
                    if let Some(input) = &state.input {
                        input.set_value(&text, cx);
                    }
                    cx.notify();
                });
            }
            if let Some(window) = window {
                let next = if text.is_empty() {
                    URL_INPUT
                } else {
                    CHECK_AGAIN
                };
                nav::request_focus_when_available(next, window);
            }
            if removing {
                toast::show_success(tr("settings.self_hosted_removed"), settings_toast(), cx);
            } else {
                let mut options = settings_toast();
                options.message = Some(tr("settings.self_hosted_saved_applied").to_string());
                toast::show_success(tr("settings.self_hosted_saved"), options, cx);
            }
        }
        Err(error) if error == "INVALID_URL" => {
            let typed = url.unwrap_or_default();
            with_state(cx, |state| state.invalid = Some(typed));
            toast::show_error(tr("settings.self_hosted_invalid_url"), settings_toast(), cx);
        }
        Err(error) => {
            log::error!("self-hosted: couldn't save the server: {error}");
            toast::show_error(
                crate::app::tr_with(
                    "settings.self_hosted_save_failed",
                    &[("error", error.as_str().into())],
                ),
                settings_toast(),
                cx,
            );
        }
    }
}

fn item(id: &str) -> FocusOverrideTarget {
    FocusOverrideTarget::item(id)
}

/// Above the section: the last provider shown, or the header without any.
fn above() -> FocusOverrideTarget {
    super::integrations::last_checkbox().map_or_else(super::section::header_return, item)
}

/// The self-hosted server section.
pub fn render(state: &SelfHostedState, window: &mut Window, cx: &App) -> AnyElement {
    let status = crate::services::self_hosted::status(cx)
        .read(cx)
        .status
        .clone();
    let saved = saved_url();
    let typed = state
        .input
        .as_ref()
        .map(|input| input.value(cx))
        .unwrap_or_default();
    let url = typed.trim().to_string();
    let dirty = url != saved;
    let testing = state.testing;
    let invalid = state.invalid.as_deref() == Some(url.as_str());
    let test_result = state
        .test
        .as_ref()
        .filter(|(tested, _)| *tested == url)
        .map(|(_, probe)| test_line(probe));
    let below = if saved.is_empty() {
        FocusOverrideTarget::Block
    } else {
        item(CHECK_AGAIN)
    };

    let content = Group::vertical("self-hosted-region").scope(|| {
        let (status_text, severity) = status_line(&status);
        let status_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::spacing(2.)))
            .child(
                div()
                    .size(px(10.))
                    .rounded(px(5.))
                    .flex_none()
                    .bg(color(severity)),
            )
            .child(
                div()
                    .text_color(theme::white(0.92))
                    .text_size(px(16.))
                    .child(status_text),
            )
            .children(details(&status).into_iter().map(|detail| {
                div()
                    .text_size(px(14.))
                    .text_color(theme::white(0.6))
                    .child(SharedString::from(format!("· {detail}")))
            }));

        let field = state.input.as_ref().map(|input| {
            // Enter in the field (the keyboard's too) saves
            let submitted = url.clone();
            input.info_mut().submit = Some(Handler::new(move |_, cx| {
                if submitted != saved_url() {
                    save(Some(submitted.clone()), None, cx);
                }
            }));
            InputField {
                input: Input {
                    state: input,
                    focus_id: URL_INPUT,
                    placeholder: "https://cloud.example.com".into(),
                    icon_left: None,
                    navigation_overrides: Some(
                        FocusOverrides::new()
                            .with(FocusDirection::Up, above())
                            .with(FocusDirection::Right, item(TEST))
                            .with(FocusDirection::Down, below.clone()),
                    ),
                    collapsed: false,
                },
                extras: InputExtras {
                    label: Some(tr("settings.self_hosted_server_url")),
                    disabled: false,
                    ..Default::default()
                },
            }
            .render(window)
        });
        let test_button = Button::new(
            TEST,
            if testing {
                tr("settings.self_hosted_testing")
            } else {
                tr("settings.self_hosted_test_connection")
            },
        )
        .variant(Variant::Secondary)
        .icon("arrows-clockwise", 18.)
        .loading(testing)
        // not disabled while testing: a disabled button loses the focus
        .disabled(url.is_empty())
        .full_width()
        .navigation_overrides(
            FocusOverrides::new()
                .with(FocusDirection::Up, above())
                .with(FocusDirection::Left, item(URL_INPUT))
                .with(FocusDirection::Right, item(SAVE))
                .with(FocusDirection::Down, below.clone()),
        )
        .on_click({
            let url = url.clone();
            Handler::new(move |_, cx| {
                if !url.is_empty() && !testing {
                    test(url.clone(), cx);
                }
            })
        })
        .render(window);
        let save_button = Button::new(SAVE, tr("settings.save_changes"))
            .variant(Variant::Secondary)
            .icon("floppy-disk", 18.)
            .disabled(!dirty)
            .full_width()
            .navigation_overrides(
                FocusOverrides::new()
                    .with(FocusDirection::Up, above())
                    .with(FocusDirection::Left, item(TEST))
                    .with(FocusDirection::Down, below.clone()),
            )
            .on_click({
                let url = url.clone();
                Handler::new(move |window, cx| save(Some(url.clone()), Some(window), cx))
            })
            .render(window);

        // the helper line: the refused URL, the test's answer, or the hint
        let helper = if invalid {
            div()
                .text_color(color(Severity::Danger))
                .child(tr("settings.self_hosted_invalid_url"))
        } else if let Some((sentence, severity)) = test_result {
            div().text_color(color(severity)).child(sentence)
        } else {
            div()
                .text_color(theme::white(0.6))
                .child(tr("settings.self_hosted_server_url_hint"))
        };

        let actions = (!saved.is_empty()).then(|| {
            let check = Button::new(CHECK_AGAIN, tr("settings.self_hosted_check_again"))
                .variant(Variant::Secondary)
                .icon("arrow-clockwise", 18.)
                .navigation_overrides(
                    FocusOverrides::new()
                        .with(FocusDirection::Up, item(URL_INPUT))
                        .with(FocusDirection::Right, item(REMOVE))
                        .with(FocusDirection::Down, FocusOverrideTarget::Block),
                )
                .on_click(Handler::new(|_, _| self_hosted::refresh_soon()))
                .render(window);
            let remove = Button::new(REMOVE, tr("settings.self_hosted_disconnect"))
                .variant(Variant::Danger)
                .icon("trash", 18.)
                .navigation_overrides(
                    FocusOverrides::new()
                        .with(FocusDirection::Up, item(URL_INPUT))
                        .with(FocusDirection::Left, item(CHECK_AGAIN))
                        .with(FocusDirection::Down, FocusOverrideTarget::Block),
                )
                .on_click(Handler::new(|window, cx| save(None, Some(window), cx)))
                .render(window);
            div()
                .flex()
                .gap(px(theme::spacing(2.)))
                .child(div().w(px(240.)).child(check))
                .child(div().w(px(240.)).child(remove))
        });

        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(theme::spacing(4.)))
            .w_full()
            .child(nav::elements::region_probe("self-hosted-region"))
            .child(status_row)
            // one line per version mismatch
            .children(mismatch_lines(&status).into_iter().map(|(line, severity)| {
                div()
                    .text_size(px(14.))
                    .line_height(gpui::relative(1.4))
                    .text_color(color(severity))
                    .child(line)
            }))
            // the URL row: the field takes the rest, the buttons 200px each
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(theme::spacing(2.)))
                    .w_full()
                    .child(div().flex_1().min_w_0().children(field))
                    .child(div().flex_none().w(px(200.)).child(test_button))
                    .child(div().flex_none().w(px(200.)).child(save_button)),
            )
            .child(helper.text_size(px(14.)).line_height(gpui::relative(1.4)))
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(gpui::relative(1.4))
                    .text_color(theme::white(0.5))
                    .child(tr("settings.self_hosted_apply_note")),
            )
            .children(actions)
            .into_any_element()
    });
    settings_section(
        &tr("settings.self_hosted_server"),
        text(&tr("settings.self_hosted_description")),
        Some(content),
    )
}
