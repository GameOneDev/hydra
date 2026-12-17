//! Fork: the library's one-click Steam import button (v4's
//! library-steam-import-button), beside Add game / Scan games on every OS.

use gpui::{
    App, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px, svg,
};

use crate::app::tr;
use crate::assets::icon;
use crate::theme::{self, hex, white};

pub fn render(_cx: &App) -> gpui::AnyElement {
    let action_slot = crate::custom_theme::slot::LIBRARY_ACTION;
    let importing = crate::services::steam_import::is_importing();
    let button = div()
        .id("import-steam-games")
        .map(crate::components::focus::keyboard_button)
        .size(px(40.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(white(0.0))
        .map(|d| crate::custom_theme::apply::surface(d, action_slot, 8.))
        .hover(move |s| crate::custom_theme::apply::hover(s.bg(white(0.1)), action_slot))
        .when(!importing, |d| d.cursor_pointer())
        .when(importing, |d| d.opacity(0.6))
        .flex()
        .items_center()
        .justify_center()
        .on_click(|_, _, cx| crate::services::steam_import::import(cx))
        .child(
            svg()
                .path(icon(if importing { "sync" } else { "steam-logo" }))
                .size(px(16.))
                .text_color(
                    crate::custom_theme::apply::icon_color(action_slot)
                        .unwrap_or(hex(theme::MUTED)),
                ),
        );
    crate::components::tooltip::attach(
        button,
        "import-steam-games",
        tr("library.import_steam_games_tooltip"),
        crate::components::tooltip::Place::Bottom,
    )
    .into_any_element()
}
