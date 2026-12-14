//! Fork: the online friends bar in the title bar, left of the self-hosted
//! pill (v4's `online-friends-bar`). Each friend online is a button with the
//! avatar and its presence dot, the name and, while they play, the game's
//! icon and title; a click opens their profile. The list comes from
//! [`crate::services::online_friends`]; signed out or with nobody online
//! the bar is not drawn.
//!
//! The bar takes at most half the window and never squeezes the search
//! under [`SEARCH_ROOM`]: past that it scrolls sideways (wheel included).

use gpui::{
    App, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, img, prelude::FluentBuilder, px,
};

use crate::app::{tr_with, tr_with_string};
use crate::components::gamification::frame;
use crate::services::online_friends::{self, AVATAR_SIZE, GAME_ICON_SIZE};
use crate::theme::{self, hex, white};

/// The room the search keeps beside the bar (v4 4cacf591d).
pub const SEARCH_ROOM: f32 = 260.;

/// v4's game colour (#4ade80).
const PLAYING: u32 = 0x4ade80;

/// A session in whole hours and minutes, at least a minute.
fn split(seconds: f64) -> (i64, i64) {
    let minutes = ((seconds.max(0.) / 60.).floor() as i64).max(1);
    (minutes / 60, minutes % 60)
}

/// A session length: "1h 5m" or "12m".
fn duration(seconds: f64) -> String {
    let (hours, minutes) = split(seconds);
    if hours > 0 {
        tr_with_string(
            "header.session_duration_hours",
            &[("hours", hours.into()), ("minutes", minutes.into())],
        )
    } else {
        tr_with_string(
            "header.session_duration_minutes",
            &[("minutes", minutes.into())],
        )
    }
}

fn tip(friend: &hydra_core::chat::UserFriend) -> gpui::SharedString {
    let name = friend.display_name.as_str();
    let Some(game) = &friend.current_game else {
        return name.to_string().into();
    };
    match game.session_duration_in_seconds.filter(|s| *s > 0.) {
        Some(seconds) => tr_with(
            "header.online_friend_playing_for",
            &[
                ("displayName", name.into()),
                ("title", game.title.as_str().into()),
                ("duration", duration(seconds).into()),
            ],
        ),
        None => tr_with(
            "header.online_friend_playing",
            &[
                ("displayName", name.into()),
                ("title", game.title.as_str().into()),
            ],
        ),
    }
}

/// The bar, or None when there is nothing to show.
pub fn render(signed_in: bool, window: &Window, cx: &App) -> Option<impl IntoElement> {
    if !signed_in {
        return None;
    }
    let state = online_friends::entity(cx)?;
    let state = state.read(cx);
    if state.friends.is_empty() {
        return None;
    }
    let max_width = (f32::from(window.viewport_size().width) * 0.5).max(0.);
    let items = state.friends.iter().map(|friend| {
        let avatar = div()
            .relative()
            .flex_none()
            .child(frame::avatar(
                AVATAR_SIZE as f32,
                state.image(friend.profile_image_url.as_deref()),
            ))
            .child(
                div()
                    .absolute()
                    .right(px(-2.))
                    .bottom(px(-2.))
                    .size(px(8.))
                    .rounded(px(4.))
                    .border_2()
                    .border_color(hex(theme::DARK_BACKGROUND))
                    .bg(hex(theme::SUCCESS)),
            );
        let game = friend.current_game.as_ref().map(|game| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .max_w(px(160.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(hex(PLAYING))
                .text_size(px(11.))
                .children(state.image(game.icon_url.as_deref()).map(|icon| {
                    img(icon)
                        .flex_none()
                        .size(px(GAME_ICON_SIZE as f32))
                        .rounded(px(2.))
                }))
                .child(game.title.clone())
        });
        let id = friend.id.clone();
        let el = div()
            .id(gpui::SharedString::from(format!(
                "online-friend-{}",
                friend.id
            )))
            .occlude()
            .map(crate::components::focus::keyboard_button)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(4.))
            .opacity(0.8)
            .text_size(px(theme::SMALL_SIZE))
            .text_color(hex(theme::MUTED))
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|s| s.opacity(1.).bg(white(0.1)))
            .child(avatar)
            .child(
                div()
                    .max_w(px(120.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(friend.display_name.clone()),
            )
            .children(game)
            .on_click(move |_, _, cx| crate::shell::navigate(format!("/profile/{id}"), cx));
        crate::components::title_tip::title(el, tip(friend))
    });
    Some(
        div()
            .id("title-bar-online-friends")
            .occlude()
            .flex()
            .flex_row()
            .flex_shrink(1.)
            .items_center()
            .gap(px(4.))
            .mr(px(16.))
            .min_w(px(0.))
            .max_w(px(max_width))
            .overflow_x_scroll()
            .children(items),
    )
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn a_session_counts_at_least_a_minute() {
        assert_eq!(split(5.), (0, 1));
        assert_eq!(split(3900.), (1, 5));
        assert_eq!(split(-3.), (0, 1));
    }
}
