//! Fork: v4's version tag next to the Hydra mark (`.title-bar__version`):
//! the running version in a small bordered box. Upstream's v5 dropped it.

use gpui::{Div, InteractiveElement, ParentElement, Styled, div, px};

use crate::theme::{self, hex, white};

/// The room the tag takes in the brand area: its text, its padding, its
/// border and the gap before it (an estimate: the update indicator gets the
/// rest).
pub fn width() -> f32 {
    let text = label().chars().count() as f32 * 6.5;
    text + 2.0 * 8.0 + 2.0 + GAP
}

/// The space between the mark and the tag.
const GAP: f32 = 8.0;

fn label() -> String {
    format!("v{}", hydra_core::config::app_version())
}

/// The tag, `v5.0.2`.
pub fn chip() -> Div {
    div().flex_none().ml(px(GAP)).child(
        div()
            .id("title-bar-version")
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
            .hover(|s| s.text_color(hex(theme::MUTED)))
            .child(label()),
    )
}
