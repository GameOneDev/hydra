//! Fork: v4's version tag next to the Hydra mark (`.title-bar__version`):
//! the running version in a small bordered box. Upstream's v5 dropped it.
//!
//! A prerelease (a version with `-`, like `5.0.3-beta.1`) is drawn in the
//! warning yellow, so a beta install reads as one at a glance. Where the
//! whole `v5.0.3-beta.1` doesn't fit (macOS's traffic lights leave ~75 px),
//! it shows just the prerelease part (`beta.1`); a stable version never
//! shortens.

use gpui::{App, Div, ParentElement, Styled, div, prelude::*, px};

use crate::services::app_update::Phase;
use crate::theme::{self, hex, white, with_alpha};

/// v4's `gap: $spacing-unit` between the title and the tag.
const GAP: f32 = 8.0;
/// The update indicator's smallest size (its glyph or ring): the tag only
/// shows when it leaves at least this much.
const INDICATOR_MIN: f32 = 26.0;
/// The estimated width of one character of the tag's text.
const CHAR_W: f32 = 6.5;
/// The tag's horizontal padding (both sides) and border.
const CHROME_W: f32 = 2.0 * 8.0 + 2.0;

#[derive(Debug, PartialEq)]
pub struct VersionTag {
    /// The room it takes in the brand row (an estimate of its text, plus
    /// padding, border and the gap).
    pub width: f32,
    after_mark: bool,
    text: String,
    /// A prerelease: drawn in the warning yellow.
    prerelease: bool,
}

/// The prerelease part of a semver `version` (`beta.1` in `5.0.3-beta.1`,
/// without build metadata), if it has one.
fn prerelease(version: &str) -> Option<&str> {
    let version = version.split('+').next().unwrap_or_default();
    let (_, pre) = version.split_once('-')?;
    (!pre.is_empty()).then_some(pre)
}

/// The tag for `version` in `room`, leaving at least `needed` of it: the
/// whole `v<version>`, else (a prerelease) the prerelease part alone, else
/// none.
fn choose(version: &str, room: f32, after_mark: bool, needed: f32) -> Option<VersionTag> {
    let pre = prerelease(version);
    let full = format!("v{version}");
    let candidates = std::iter::once(full).chain(pre.map(str::to_string));
    candidates
        .map(|text| {
            let width = text.chars().count() as f32 * CHAR_W
                + CHROME_W
                + if after_mark { GAP } else { 0.0 };
            VersionTag {
                width,
                after_mark,
                text,
                prerelease: pre.is_some(),
            }
        })
        .find(|tag| room - tag.width >= needed)
}

/// The tag, if the brand row has `room` for it: with no update showing,
/// the whole room (macOS's traffic lights leave little else); while the
/// update indicator shows, only if that keeps its smallest size (the tag
/// gives way, not the indicator). `after_mark`: the mark comes before it
/// (the gap only sits between the two, as in v4's flex gap).
pub fn fits(room: f32, after_mark: bool, cx: &App) -> Option<VersionTag> {
    let updating = crate::services::app_update::entity(cx)
        .is_some_and(|u| !matches!(u.read(cx).phase, Phase::Hidden));
    let needed = if updating { INDICATOR_MIN } else { 0.0 };
    choose(hydra_core::config::app_version(), room, after_mark, needed)
}

impl VersionTag {
    /// `v5.0.2`, styled like v4's tag (not a button here: v5 has no
    /// changelog panel to open, so no hover either); a prerelease in yellow.
    pub fn element(&self) -> Div {
        let (border, bg, text) = if self.prerelease {
            let warning = hex(theme::WARNING);
            (with_alpha(warning, 0.6), with_alpha(warning, 0.08), warning)
        } else {
            (theme::border(), white(0.04), hex(theme::BODY))
        };
        div()
            .flex_none()
            .when(self.after_mark, |d| d.ml(px(GAP)))
            .child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_size(px(theme::TINY_SIZE))
                    .line_height(px(14.))
                    .text_color(text)
                    .whitespace_nowrap()
                    .child(self.text.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(version: &str, room: f32, needed: f32) -> Option<String> {
        choose(version, room, true, needed).map(|tag| tag.text)
    }

    #[test]
    fn stable_versions_show_whole_or_not_at_all() {
        // v5.0.3: 6 characters, 39 + 18 + 8 = 65
        let tag = choose("5.0.3", 75.0, true, 0.0).unwrap();
        assert_eq!(tag.text, "v5.0.3");
        assert_eq!(tag.width, 65.0);
        assert!(!tag.prerelease);
        assert_eq!(text("5.0.3", 64.0, 0.0), None);
        // the update indicator keeps its smallest size
        assert_eq!(text("5.0.3", 75.0, INDICATOR_MIN), None);
    }

    #[test]
    fn a_prerelease_falls_back_to_its_prerelease_part() {
        assert_eq!(
            text("5.0.3-beta.1", 200.0, 0.0).as_deref(),
            Some("v5.0.3-beta.1")
        );
        // macOS at the default sidebar width
        let tag = choose("5.0.3-beta.1", 75.0, true, 0.0).unwrap();
        assert_eq!(tag.text, "beta.1");
        assert!(tag.prerelease);
        assert_eq!(text("5.0.3-beta.1", 75.0, INDICATOR_MIN), None);
        assert_eq!(text("5.0.3-beta.1", 40.0, 0.0), None);
        // build metadata isn't part of it
        assert_eq!(text("5.0.3-rc.2+abc", 75.0, 0.0).as_deref(), Some("rc.2"));
        assert_eq!(prerelease("5.0.3"), None);
        assert_eq!(prerelease("5.0.3+abc"), None);
        assert_eq!(prerelease("5.0.3+build-1"), None);
    }
}
