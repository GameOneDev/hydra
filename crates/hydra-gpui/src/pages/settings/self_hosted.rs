//! Fork: the self-hosted server category. The URL (tested before or after
//! saving, applied at once, no relaunch), the server's status from the
//! monitor, a re-check, and removing the server. The strings are the v4
//! fork's (`settings.self_hosted_*`).

use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::*, px,
};
use gpui_elements::editable_text::{EditableTextState, TextChanged};
use hydra_core::self_hosted::{self, ServerState, probe::Probe};

use super::SettingsPage;
use crate::app::{self, tr, tr_count, tr_with};
use crate::components::text_field::{FieldTheme, field, text_state};
use crate::components::{ButtonTheme, button, toast};
use crate::theme::{self, hex};
use crate::ui_thread;

/// The form: the URL being edited, a test in flight, the last test (for
/// the text it tested: editing the URL drops it).
pub struct Form {
    url: Entity<EditableTextState>,
    url_text: String,
    invalid: bool,
    testing: bool,
    test: Option<Probe>,
    _subs: Vec<gpui::Subscription>,
}

fn saved_url() -> String {
    self_hosted::url().unwrap_or_default()
}

fn latency(ms: Option<u64>) -> SharedString {
    tr_with(
        "settings.self_hosted_latency",
        &[("latency", (ms.unwrap_or_default() as i64).into())],
    )
}

/// The status line the monitor's last probe calls for.
fn status_line(status: &self_hosted::Status) -> (SharedString, u32) {
    let error = status.error.clone().unwrap_or_default();
    match status.state {
        ServerState::Disabled => (tr("settings.self_hosted_status_disabled"), theme::MUTED),
        ServerState::Checking => (tr("settings.self_hosted_status_checking"), theme::MUTED),
        ServerState::Online => (tr("settings.self_hosted_status_online"), theme::SUCCESS),
        ServerState::Degraded => (
            tr_with(
                "settings.self_hosted_status_degraded",
                &[("error", error.as_str().into())],
            ),
            theme::WARNING,
        ),
        ServerState::Offline => (
            tr_with(
                "settings.self_hosted_status_offline",
                &[("error", error.as_str().into())],
            ),
            theme::DANGER,
        ),
    }
}

/// What a connection test found, in a sentence.
fn test_line(probe: &Probe) -> (SharedString, u32) {
    let error = probe.error.clone().unwrap_or_default();
    match probe.state() {
        ServerState::Online => (
            tr_with(
                "settings.self_hosted_test_success",
                &[(
                    "latency",
                    (probe.latency_ms.unwrap_or_default() as i64).into(),
                )],
            ),
            theme::SUCCESS,
        ),
        ServerState::Degraded => (
            tr_with(
                "settings.self_hosted_test_degraded",
                &[("error", error.as_str().into())],
            ),
            theme::WARNING,
        ),
        _ => (
            tr_with(
                "settings.self_hosted_test_unreachable",
                &[("error", error.as_str().into())],
            ),
            theme::DANGER,
        ),
    }
}

impl SettingsPage {
    fn self_hosted_form(&mut self, cx: &mut Context<Self>) -> &mut Form {
        if self.self_hosted.is_none() {
            let url = text_state(cx);
            let saved = saved_url();
            url.update(cx, |t, cx| t.emplace(&saved, cx));
            let edited = cx.subscribe(
                &url,
                |page: &mut SettingsPage, state, _: &TextChanged, cx| {
                    let text = state.read(cx).as_str().to_string();
                    if let Some(form) = page.self_hosted.as_mut() {
                        form.url_text = text;
                        form.invalid = false;
                        form.test = None;
                    }
                    cx.notify();
                },
            );
            // the monitor's answers redraw the status
            let status = cx.observe(&crate::services::self_hosted::status(cx), |_, _, cx| {
                cx.notify()
            });
            self.self_hosted = Some(Form {
                url,
                url_text: saved,
                invalid: false,
                testing: false,
                test: None,
                _subs: vec![edited, status],
            });
        }
        self.self_hosted.as_mut().expect("self-hosted form")
    }

    fn self_hosted_test(&mut self, cx: &mut Context<Self>) {
        let form = self.self_hosted_form(cx);
        if form.testing {
            return;
        }
        form.testing = true;
        form.test = None;
        let url = form.url_text.clone();
        let tested = url.clone();
        let weak = cx.entity().downgrade();
        ui_thread::spawn(
            "self-hosted-test",
            move || self_hosted::test_url(&url),
            move |probe, cx| {
                let _ = weak.update(cx, |page, cx| {
                    if let Some(form) = page.self_hosted.as_mut() {
                        form.testing = false;
                        // an answer about text since edited, saved or removed
                        // is dropped
                        if form.url_text == tested {
                            if probe.error.as_deref() == Some("INVALID_URL") {
                                form.invalid = true;
                            } else {
                                form.test = Some(probe);
                            }
                        }
                    }
                    cx.notify();
                });
            },
        );
        cx.notify();
    }

    /// Saves the URL (blank removes the server) and applies it at once.
    fn self_hosted_save(&mut self, url: Option<String>, cx: &mut Context<Self>) {
        let removing = url.as_deref().is_none_or(|u| u.trim().is_empty());
        match self_hosted::set_url(&app::db(), url.as_deref()) {
            Ok(saved) => {
                let text = saved.clone().unwrap_or_default();
                let form = self.self_hosted_form(cx);
                form.url_text = text.clone();
                form.test = None;
                let state = form.url.clone();
                state.update(cx, |t, cx| t.emplace(&text, cx));
                if removing {
                    toast::success(tr("settings.self_hosted_removed"), cx);
                } else {
                    toast::show(
                        toast::Kind::Success,
                        tr("settings.self_hosted_saved"),
                        Some(tr("settings.self_hosted_saved_applied")),
                        toast::DEFAULT_MS,
                        cx,
                    );
                }
            }
            Err(error) if error == "INVALID_URL" => {
                self.self_hosted_form(cx).invalid = true;
                toast::error(tr("settings.self_hosted_invalid_url"), cx);
            }
            // the preference couldn't be written: the server isn't applied
            Err(error) => {
                log::error!(target: "self-hosted", "couldn't save the server: {error}");
                toast::error(
                    tr_with(
                        "settings.self_hosted_save_failed",
                        &[("error", error.as_str().into())],
                    ),
                    cx,
                );
            }
        }
        cx.notify();
    }

    pub(super) fn self_hosted_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let status = crate::services::self_hosted::status(cx)
            .read(cx)
            .status
            .clone();
        let form = self.self_hosted_form(cx);
        let url_state = form.url.clone();
        let url_text = form.url_text.trim().to_string();
        let (invalid, testing) = (form.invalid, form.testing);
        let test = form.test.clone();
        let saved = saved_url();
        let dirty = url_text != saved;
        let (status_text, status_color) = status_line(&status);
        let details: Vec<SharedString> = if status.state == ServerState::Online {
            vec![
                status
                    .version
                    .as_deref()
                    .map(|v| {
                        tr_with(
                            "settings.self_hosted_server_version",
                            &[("version", v.into())],
                        )
                    })
                    .unwrap_or_else(|| tr("settings.self_hosted_version_unknown")),
                latency(status.latency_ms),
                tr_count(
                    "settings.self_hosted_features_available",
                    status.features.len() as f64,
                    &[],
                ),
            ]
        } else {
            Vec::new()
        };
        let body = |text: SharedString| div().text_color(hex(theme::BODY)).child(text);
        let url_row = div()
            .flex()
            .gap(px(8.))
            .child(
                field(
                    "self-hosted-url",
                    &url_state,
                    "https://cloud.example.com",
                    FieldTheme::Primary,
                    None,
                    true,
                    invalid,
                )
                .flex_1(),
            )
            .child(
                button("self-hosted-test", ButtonTheme::Outline)
                    .flex_none()
                    .disabled(testing || url_text.is_empty())
                    .label(if testing {
                        tr("settings.self_hosted_testing")
                    } else {
                        tr("settings.self_hosted_test_connection")
                    })
                    .on_click(
                        cx.listener(|page: &mut SettingsPage, _, _, cx| page.self_hosted_test(cx)),
                    ),
            )
            .child(
                button("self-hosted-save", ButtonTheme::Primary)
                    .flex_none()
                    .disabled(!dirty)
                    .label(tr("settings.save_changes"))
                    .on_click(cx.listener(move |page: &mut SettingsPage, _, _, cx| {
                        let url = page.self_hosted.as_ref().map(|f| f.url_text.clone());
                        page.self_hosted_save(url, cx)
                    })),
            );
        let status_row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(8.))
                    .rounded(px(4.))
                    .flex_none()
                    .bg(hex(status_color)),
            )
            .child(div().text_color(hex(theme::BODY)).child(status_text))
            .children(details.into_iter().map(|text| {
                div()
                    .text_size(px(12.))
                    .text_color(hex(theme::MUTED))
                    .child(SharedString::from(format!("· {text}")))
            }));
        let actions = (!saved.is_empty()).then(|| {
            div()
                .flex()
                .gap(px(8.))
                .child(
                    button("self-hosted-check", ButtonTheme::Outline)
                        .label(tr("settings.self_hosted_check_again"))
                        .on_click(|_, _, _| self_hosted::refresh_soon()),
                )
                .child(
                    button("self-hosted-remove", ButtonTheme::Danger)
                        .label(tr("settings.self_hosted_disconnect"))
                        .on_click(cx.listener(|page: &mut SettingsPage, _, _, cx| {
                            page.self_hosted_save(None, cx)
                        })),
                )
        });
        let test_row = test.as_ref().map(|probe| {
            let (text, color) = test_line(probe);
            div()
                .id("self-hosted-test-result")
                .text_size(px(12.))
                .text_color(hex(color))
                .child(text)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .pt(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .map(super::group_box)
                    .child(body(tr("settings.self_hosted_description")))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(body(tr("settings.self_hosted_server_url")))
                            .child(url_row)
                            .when(invalid, |d| {
                                d.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(hex(theme::DANGER))
                                        .child(tr("settings.self_hosted_invalid_url")),
                                )
                            })
                            .children(test_row)
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(hex(theme::MUTED))
                                    .child(tr("settings.self_hosted_server_url_hint")),
                            ),
                    )
                    .child(status_row)
                    .children(actions)
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(hex(theme::MUTED))
                            .child(tr("settings.self_hosted_apply_note")),
                    ),
            )
            .into_any_element()
    }
}
