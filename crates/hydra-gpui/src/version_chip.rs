//! Fork: v4's version tag next to the Hydra mark (`.title-bar__version`):
//! the running version in a small bordered box. Upstream's v5 dropped it.

use gpui::{App, Div, ParentElement, Styled, div, prelude::*, px};

use crate::services::app_update::Phase;
use crate::theme::{self, hex, white};

/// v4's `gap: $spacing-unit` between the title and the tag.
const GAP: f32 = 8.0;
/// The update indicator's smallest size (its glyph or ring): the tag only
/// shows when it leaves at least this much.
const INDICATOR_MIN: f32 = 26.0;

pub struct VersionTag {
    /// The room it takes in the brand row (an estimate of its text, plus
    /// padding, border and the gap).
    pub width: f32,
    after_mark: bool,
}

fn label() -> String {
    format!("v{}", hydra_core::config::app_version())
}

/// The tag, if the brand row has `room` for it: with no update showing,
/// the whole room (macOS's traffic lights leave little else); while the
/// update indicator shows, only if that keeps its smallest size (the tag
/// gives way, not the indicator). `after_mark`: the mark comes before it
/// (the gap only sits between the two, as in v4's flex gap).
pub fn fits(room: f32, after_mark: bool, cx: &App) -> Option<VersionTag> {
    let text = label().chars().count() as f32 * 6.5;
    let width = text + 2.0 * 8.0 + 2.0 + if after_mark { GAP } else { 0.0 };
    let updating = crate::services::app_update::entity(cx)
        .is_some_and(|u| !matches!(u.read(cx).phase, Phase::Hidden));
    let needed = if updating { INDICATOR_MIN } else { 0.0 };
    (room - width >= needed).then_some(VersionTag { width, after_mark })
}

impl VersionTag {
    /// `v5.0.2`, styled like v4's tag (not a button here: v5 has no
    /// changelog panel to open, so no hover either).
    pub fn element(&self) -> Div {
        div()
            .flex_none()
            .when(self.after_mark, |d| d.ml(px(GAP)))
            .child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(white(0.04))
                    .text_size(px(theme::TINY_SIZE))
                    .line_height(px(14.))
                    .text_color(hex(theme::BODY))
                    .whitespace_nowrap()
                    .child(label()),
            )
    }
}
