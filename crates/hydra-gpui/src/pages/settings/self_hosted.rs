//! Fork: the self-hosted server category. The URL (tested before or after
//! saving, applied at once, no relaunch), the server's status from the
//! monitor, a re-check, and removing the server. A
//! `hydralauncher://self-hosted` link fills the URL in and tests it; it is
//! never saved without Save. The strings are the v4 fork's
//! (`settings.self_hosted_*`).

use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::*, px, svg,
};
use gpui_elements::editable_text::{EditableTextState, TextChanged};
use hydra_core::self_hosted::{self, probe::Probe};

use super::SettingsPage;
use crate::app::{self, tr, tr_with};
use crate::assets::icon;
use crate::components::text_field::{FieldTheme, field, text_state};
use crate::components::{ButtonTheme, button, toast};
use crate::nav::NavEvent;
use crate::self_hosted_text::{Severity, details, mismatch_lines, status_line, test_line};
use crate::theme::{self, hex};
use crate::ui_thread;

/// The form: the URL being edited, a test in flight, the last test (for
/// the text it tested: editing the URL drops it).
pub struct Form {
    url: Entity<EditableTextState>,
    url_text: String,
    invalid: bool,
    testing: bool,
    /// Which test is the current one: a test started over a running one
    /// (a link arriving) makes the older one's answer stale.
    test_run: u64,
    test: Option<Probe>,
    /// The URL a `hydralauncher://self-hosted` link filled in, until it is
    /// edited or saved: the field says where it came from.
    link: Option<String>,
    _subs: Vec<gpui::Subscription>,
}

fn saved_url() -> String {
    self_hosted::url().unwrap_or_default()
}

/// A URL a link may fill in, and so test without anyone pressing Test: a
/// server's base address and nothing else. A query or a fragment would
/// change the path the probe requests (it appends `/health`), and
/// credentials have no place in a link.
fn link_url_ok(url: &str) -> bool {
    self_hosted::url::is_valid(url)
        && reqwest::Url::parse(url).is_ok_and(|parsed| {
            parsed.query().is_none()
                && parsed.fragment().is_none()
                && parsed.username().is_empty()
                && parsed.password().is_none()
        })
}

/// The color of a status or test sentence.
fn color(severity: Severity) -> u32 {
    match severity {
        Severity::Muted => theme::MUTED,
        Severity::Success => theme::SUCCESS,
        Severity::Warning => theme::WARNING,
        Severity::Danger => theme::DANGER,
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
                        // the field set to what the form already holds (a
                        // save or a link filling it in) is no edit
                        if form.url_text == text {
                            return;
                        }
                        if form.link.as_deref() != Some(text.trim()) {
                            form.link = None;
                        }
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
                test_run: 0,
                test: None,
                link: None,
                _subs: vec![edited, status],
            });
        }
        self.self_hosted.as_mut().expect("self-hosted form")
    }

    fn self_hosted_test(&mut self, cx: &mut Context<Self>) {
        self.start_self_hosted_test(false, cx);
    }

    /// Tests the field's URL. `restart`: even over a running test, whose
    /// answer is then dropped.
    fn start_self_hosted_test(&mut self, restart: bool, cx: &mut Context<Self>) {
        let form = self.self_hosted_form(cx);
        if form.testing && !restart {
            return;
        }
        form.testing = true;
        form.test = None;
        form.test_run += 1;
        let run = form.test_run;
        let url = form.url_text.clone();
        let tested = url.clone();
        let weak = cx.entity().downgrade();
        ui_thread::spawn(
            "self-hosted-test",
            move || self_hosted::test_url(&url),
            move |probe, cx| {
                let _ = weak.update(cx, |page, cx| {
                    if let Some(form) = page.self_hosted.as_mut() {
                        // a test started since owns the flag and the answer
                        if form.test_run != run {
                            return;
                        }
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

    /// `?serverUrl=…` (a `hydralauncher://self-hosted` link, from a server's
    /// homepage): the URL goes in the field and is tested. Saving stays
    /// the person's own step, so a link alone can't send their saves to a
    /// server they didn't choose.
    pub fn open_self_hosted_link(&mut self, url: Option<&str>, cx: &mut Context<Self>) {
        let Some(url) = url.and_then(self_hosted::url::normalize) else {
            return;
        };
        // applied once: Back to this entry, or the same link clicked again,
        // would otherwise refill the field over what the person did since
        cx.emit(NavEvent::Replace("/settings?tab=self_hosted".into()));
        let saved = saved_url();
        let already = url == saved;
        let invalid = !already && !link_url_ok(&url);
        let form = self.self_hosted_form(cx);
        // the server in use: the field shows it again, nothing to save
        let text = if already { saved } else { url.clone() };
        form.url_text = text.clone();
        form.test = None;
        form.invalid = invalid;
        form.link = (!already && !invalid).then_some(url);
        let state = form.url.clone();
        state.update(cx, |t, cx| t.emplace(&text, cx));
        if already {
            toast::success(tr("settings.self_hosted_link_already"), cx);
        } else if invalid {
            toast::error(tr("settings.self_hosted_invalid_url"), cx);
        } else {
            self.start_self_hosted_test(true, cx);
        }
        cx.notify();
    }

    /// The link's Cancel: the field goes back to the server in use.
    fn self_hosted_link_cancel(&mut self, cx: &mut Context<Self>) {
        let saved = saved_url();
        let form = self.self_hosted_form(cx);
        form.url_text = saved.clone();
        form.link = None;
        form.test = None;
        form.invalid = false;
        let state = form.url.clone();
        state.update(cx, |t, cx| t.emplace(&saved, cx));
        cx.notify();
    }

    /// The card a link's unsaved address brings: the question, the address,
    /// and Save / Cancel of its own, so the step that changes the server is
    /// right where the page is read first.
    fn self_hosted_link_card(&self, url: &str, cx: &mut Context<Self>) -> AnyElement {
        let accent = |a: f32| crate::theme::rgba8(0xff, 0xc1, 0x07, a);
        div()
            .id("self-hosted-link-card")
            .flex()
            .gap(px(14.))
            .p(px(16.))
            .rounded(px(10.))
            .border_1()
            .border_color(accent(0.55))
            .bg(accent(0.08))
            .child(
                div()
                    .flex_none()
                    .size(px(40.))
                    .rounded(px(20.))
                    .bg(accent(0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(icon("database-16"))
                            .size(px(20.))
                            .text_color(hex(theme::WARNING)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(theme::MUTED))
                            .child(tr("settings.self_hosted_link_title")),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(theme::WARNING))
                            .truncate()
                            .child(SharedString::from(url.to_string())),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(hex(theme::BODY))
                            .child(tr("settings.self_hosted_link_body")),
                    )
                    .child(
                        div()
                            .pt(px(6.))
                            .flex()
                            .gap(px(8.))
                            .child(
                                button("self-hosted-link-save", ButtonTheme::Primary)
                                    .label(tr("settings.self_hosted_link_save"))
                                    .on_click(cx.listener(|page: &mut SettingsPage, _, _, cx| {
                                        let url =
                                            page.self_hosted.as_ref().map(|f| f.url_text.clone());
                                        page.self_hosted_save(url, cx)
                                    })),
                            )
                            .child(
                                button("self-hosted-link-cancel", ButtonTheme::Outline)
                                    .label(tr("settings.cancel"))
                                    .on_click(cx.listener(|page: &mut SettingsPage, _, _, cx| {
                                        page.self_hosted_link_cancel(cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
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
                form.invalid = false;
                form.link = None;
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
                log::error!("self-hosted: couldn't save the server: {error}");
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
        let from_link = form.link.is_some();
        let test = form.test.clone();
        let saved = saved_url();
        let dirty = url_text != saved;
        let (status_text, severity) = status_line(&status);
        let status_color = color(severity);
        let details = details(&status);
        // one line per version mismatch (what the server or this launcher
        // is too old for)
        let outdated: Vec<_> = mismatch_lines(&status)
            .into_iter()
            .enumerate()
            .map(|(i, (text, severity))| {
                div()
                    .id(("self-hosted-outdated", i))
                    .text_size(px(12.))
                    .text_color(hex(color(severity)))
                    .child(text)
            })
            .collect();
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
            let (text, severity) = test_line(probe);
            let color = color(severity);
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
                    // a link's address isn't in use until it is saved: asked
                    // first thing on the page, with its own buttons
                    .when(dirty && from_link, |d| {
                        d.child(self.self_hosted_link_card(&url_text, cx))
                    })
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
                    .children(outdated)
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

#[cfg(test)]
mod tests {
    use super::link_url_ok;

    #[test]
    fn a_link_fills_in_only_a_base_address() {
        assert!(link_url_ok("https://hydra.example.com"));
        assert!(link_url_ok("http://192.168.1.10:8788"));
        assert!(link_url_ok("https://example.com/hydra"));
        assert!(!link_url_ok("ftp://hydra.example.com"));
        assert!(!link_url_ok("http://192.168.1.1/cgi-bin/apply?reboot=1#"));
        assert!(!link_url_ok("http://192.168.1.1/a?b=1"));
        assert!(!link_url_ok("http://192.168.1.1/a#x"));
        assert!(!link_url_ok("https://user:pass@hydra.example.com"));
        assert!(!link_url_ok("https://user@hydra.example.com"));
    }
}
