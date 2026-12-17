//! Fork: the profile's 13-week play heatmap from the self-hosted server
//! (capability `playtime`), a port of v4's `playtime-heatmap-box.tsx`. It
//! sits in the rail between the stats and the badges, as in v4.
//!
//! - Loaded once official has answered with the profile, and only when the
//!   profile isn't locked for the viewer (private, or friends-only without a
//!   friendship); another member's heatmap leaves out the games they hid.
//! - Loaded again on the profile's reload and when the server starts or
//!   stops offering it.
//! - Days are the player's local days, as the launcher reported them; four
//!   intensity levels above none, scaled to the period's busiest day, as in
//!   v4.
//! - A day's playtime shows in a tooltip on hover (v4's), the caption under
//!   the grid keeps the period's total.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, BoxShadow, Context, InteractiveElement, IntoElement, ParentElement, Styled,
    Subscription, canvas, div, prelude::*, px,
};
use hydra_core::leaderboards::{self as lb, PlayDay};
use hydra_core::self_hosted::playtime;
use hydra_i18n::intl;
use serde_json::Value;

use super::ProfilePage;
use crate::app::{self, tr};
use crate::components::tooltip::{self, Place};
use crate::theme::{self, hex, white};
use crate::ui_thread;

/// The rail's section state of the box (after the Level box's).
pub(super) const SELF_HOSTED_PLAYTIME_SECTION: usize = 8;
/// v4's 3px between days (the leaderboards' grid keeps its 6px).
const GAP: f32 = 3.0;
/// The weekday labels' column, as in the leaderboards' layout.
const DAY_LABELS_WIDTH: f32 = 36.0;
const MIN_CELL: f32 = 12.0;
const MAX_CELL: f32 = 32.0;
/// Levels above "not played" (v4's `HEATMAP_LEVELS`).
const LEVELS: u8 = 4;

#[derive(Default)]
pub(super) struct PlaytimeBox {
    request: u64,
    days: Option<Vec<PlayDay>>,
    /// The box's width, measured last frame.
    width: Rc<Cell<Option<f32>>>,
    /// What the server offered when the box last loaded.
    offered: bool,
    /// The server the box last loaded from.
    url: Option<String>,
    /// The last load found no heatmap while the server offered one (tried
    /// again when the server comes back).
    failed: bool,
    /// The server's last probe answered.
    healthy: bool,
    watch: Option<Subscription>,
}

impl PlaytimeBox {
    /// Another profile: nothing shown until it loads.
    pub(super) fn reset(&mut self) {
        self.request += 1;
        self.days = None;
    }
}

/// One purple to pink ramp, each level lighter and stronger than the last.
fn heat_color(level: u8) -> gpui::Rgba {
    match level {
        1 => theme::rgba8(124, 77, 255, 0.28),
        2 => theme::rgba8(140, 84, 255, 0.52),
        3 => theme::rgba8(176, 96, 255, 0.8),
        4 => hex(0xe38cff),
        _ => white(0.06),
    }
}

fn heat_glow(level: u8) -> Vec<BoxShadow> {
    let (blur, color) = match level {
        3 => (4.0, theme::rgba8(176, 96, 255, 0.3)),
        4 => (6.0, theme::rgba8(227, 140, 255, 0.55)),
        _ => return Vec::new(),
    };
    vec![BoxShadow::new(px(0.), px(0.), color).blur_radius(px(blur))]
}

/// v4's `intensityLevel`: 1 to 4 by the share of the busiest day.
fn heat_level(seconds: f64, max_seconds: f64) -> u8 {
    if seconds <= 0.0 || max_seconds <= 0.0 {
        return 0;
    }
    ((seconds / max_seconds * f64::from(LEVELS)).ceil() as u8).clamp(1, LEVELS)
}

/// How many weeks fit and the day's size: the leaderboards' rule with v4's
/// 3px gap, so days grow instead of the gaps.
fn layout(width: f32, total_weeks: usize) -> (usize, f32) {
    let available = width - DAY_LABELS_WIDTH;
    let fit = ((available + GAP) / (MIN_CELL + GAP)).floor().max(1.0) as usize;
    let weeks = total_weeks.min(fit).max(1);
    let cell = ((available - GAP * (weeks as f32 - 1.0)) / weeks as f32)
        .floor()
        .clamp(MIN_CELL, MAX_CELL);
    (weeks, cell)
}

/// "Today · 1 h 20 min · Portal 2" (the leaderboards' strings).
fn cell_summary(cell: &lb::HeatCell, language: &str) -> String {
    let i18n = app::i18n();
    let label = if cell.is_today {
        i18n.t("leaderboards.today")
    } else if cell.is_yesterday {
        i18n.t("leaderboards.yesterday")
    } else {
        intl::day_label(language, cell.date_ms)
    };
    let total_minutes = (cell.seconds / 60.0).round().max(1.0) as i64;
    let (hours, minutes) = (total_minutes / 60, total_minutes % 60);
    let time = if cell.seconds <= 0.0 {
        i18n.t("leaderboards.not_played")
    } else if hours > 0 {
        i18n.t_with(
            "leaderboards.duration_hours_minutes",
            &[
                ("hours", hours.to_string().into()),
                ("minutes", minutes.to_string().into()),
            ],
        )
    } else {
        i18n.t_with(
            "leaderboards.duration_minutes",
            &[("minutes", minutes.to_string().into())],
        )
    };
    let games: String = cell
        .games
        .iter()
        .enumerate()
        .map(|(i, g)| format!("{}{g}", if i == 0 { " · " } else { ", " }))
        .collect();
    format!("{label} · {time}{games}")
}

/// A game's title in the local library, for days the server has no name of.
fn library_title(shop: &str, object_id: &str) -> Option<String> {
    app::db()
        .get_in::<Value>(hydra_db::keys::GAMES, &format!("{shop}:{object_id}"))
        .and_then(|game| {
            game.get("title")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|title| !title.is_empty())
}

impl ProfilePage {
    /// After official answered with the profile (and on the server's
    /// changes): the heatmap, when the server offers it and the profile
    /// is open to the viewer.
    pub(super) fn load_self_hosted_playtime(&mut self, cx: &mut Context<Self>) {
        if self.self_hosted_playtime.watch.is_none() {
            let status = crate::services::self_hosted::status(cx);
            let current = status.read(cx);
            self.self_hosted_playtime.offered = current.offers(playtime::FEATURE);
            self.self_hosted_playtime.url = current.url.clone();
            self.self_hosted_playtime.healthy = current.status.error.is_none();
            self.self_hosted_playtime.watch = Some(cx.observe(&status, |page, status, cx| {
                let current = status.read(cx);
                let offered = current.offers(playtime::FEATURE);
                let healthy = current.status.error.is_none();
                let state = &mut page.self_hosted_playtime;
                let changed = offered != state.offered || current.url != state.url;
                // a load that failed while the server was down, once it's back
                let recovered = offered && healthy && !state.healthy && state.failed;
                state.healthy = healthy;
                if changed || recovered {
                    state.offered = offered;
                    state.url = current.url.clone();
                    page.load_self_hosted_playtime(cx);
                    cx.notify();
                }
            }));
        }
        self.self_hosted_playtime.request += 1;
        let me = self.is_me();
        let open = self
            .profile
            .as_ref()
            .is_some_and(|profile| !hydra_core::profile::is_locked(profile, me));
        let state = &mut self.self_hosted_playtime;
        state.failed = false;
        if !state.offered || !open {
            state.days = None;
            return;
        }
        let (api, user_id, request) = (app::api(), self.user_id.clone(), state.request);
        let weak = cx.entity().downgrade();
        ui_thread::spawn(
            "profile-self-hosted-playtime",
            move || playtime::load_heatmap(&api, &user_id, me, library_title),
            move |days, cx| {
                let _ = weak.update(cx, |page, cx| {
                    if page.self_hosted_playtime.request != request {
                        return;
                    }
                    let state = &mut page.self_hosted_playtime;
                    state.failed = days.is_none() && state.offered;
                    // a failed reload keeps what was shown
                    if days.is_some() || !page.self_hosted_playtime.offered {
                        page.self_hosted_playtime.days = days;
                        cx.notify();
                    }
                });
            },
        );
    }

    /// The box's body, once loaded.
    pub(super) fn self_hosted_playtime_body(
        &mut self,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let days = self.self_hosted_playtime.days.clone()?;
        let language = app::i18n().language().to_string();
        let now = playtime::local_now_ms(chrono::Local::now());
        let heatmap = lb::build_heatmap(&days, now, playtime::WEEKS);
        let measured = self.self_hosted_playtime.width.clone();
        let width = measured.get().unwrap_or(248.0);
        let (weeks, cell) = layout(width, heatmap.len() / lb::DAYS_PER_WEEK);
        let cells = heatmap[heatmap.len() - weeks * lb::DAYS_PER_WEEK..].to_vec();
        let step = cell + GAP;
        let grid_w = weeks as f32 * step - GAP;
        let grid_h = 7.0 * step - GAP;
        let months = lb::heatmap_months(&cells);
        let max_seconds = cells.iter().map(|c| c.seconds).fold(0.0, f64::max);
        let (seconds, played) = lb::sum_heatmap(&cells);
        let i18n = app::i18n();
        let caption = match lb::heatmap_total(seconds, played) {
            lb::HeatTotal::None => i18n.t("user_profile.no_playtime_data"),
            lb::HeatTotal::Minutes(minutes) => i18n.t_count(
                "leaderboards.activity_total_minutes",
                played as f64,
                &[("minutes", (minutes as i64).to_string().into())],
            ),
            lb::HeatTotal::Hours(hours) => i18n.t_count(
                "leaderboards.activity_total",
                played as f64,
                &[("hours", i18n.format_number(hours).into())],
            ),
        };
        let grid =
            div()
                .relative()
                .w(px(grid_w))
                .h(px(grid_h))
                .children(cells.iter().enumerate().map(|(i, c)| {
                    let level = heat_level(c.seconds, max_seconds);
                    let day = div()
                        .id(gpui::ElementId::Name(
                            format!("self-hosted-heat-{}", c.date_ms).into(),
                        ))
                        .absolute()
                        .left(px((i / 7) as f32 * step))
                        .top(px((i % 7) as f32 * step))
                        .size(px(cell))
                        .rounded(px(3.))
                        .when(c.is_today, |d| d.border_1().border_color(hex(theme::MUTED)));
                    if c.is_future {
                        return day.into_any_element();
                    }
                    let day = day
                        .bg(heat_color(level))
                        .shadow(heat_glow(level))
                        .hover(|s| s.border_1().border_color(white(0.6)));
                    tooltip::attach(
                        day,
                        format!("self-hosted-heat-{}", c.date_ms),
                        cell_summary(c, &language),
                        Place::Top,
                    )
                    .into_any_element()
                }));
        let months_row = div()
            .relative()
            .h(px(14.))
            .children(months.iter().map(|(week, date)| {
                div()
                    .absolute()
                    .left(px(36.0 + *week as f32 * step))
                    .top_0()
                    .text_size(px(theme::TINY_SIZE))
                    .text_color(hex(theme::BODY))
                    .child(intl::capitalize(&intl::month_short(&language, *date)))
            }));
        let labels = div()
            .w(px(36.))
            .flex_none()
            .relative()
            .h(px(grid_h))
            .children([0usize, 2, 4].map(|i| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(i as f32 * step))
                    .h(px(cell))
                    .flex()
                    .items_center()
                    .text_size(px(theme::TINY_SIZE))
                    .text_color(hex(theme::BODY))
                    .child(intl::capitalize(&intl::weekday_short(&language, i)))
            }));
        let legend = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(theme::SMALL_SIZE))
                    .text_color(hex(theme::BODY))
                    .child(tr("leaderboards.legend_less")),
            )
            .children((0..=LEVELS).map(|level| {
                div()
                    .size(px(10.))
                    .rounded(px(2.))
                    .bg(heat_color(level))
                    .shadow(heat_glow(level))
            }))
            .child(
                div()
                    .text_size(px(theme::SMALL_SIZE))
                    .text_color(hex(theme::BODY))
                    .child(tr("leaderboards.legend_more")),
            );
        let body = div()
            .relative()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child({
                // the width the grid fits in (drawn again once it changes)
                let measured = measured.clone();
                canvas(
                    move |b, window, _| {
                        let inner = f32::from(b.size.width) - 32.0;
                        if inner > 0.0 && measured.get() != Some(inner) {
                            measured.set(Some(inner));
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
            })
            .child(months_row)
            .child(div().flex().child(labels).child(grid))
            .child(
                div()
                    .min_h(px(17.))
                    .text_size(px(theme::SMALL_SIZE))
                    .text_color(hex(theme::MUTED))
                    .child(caption),
            )
            .child(div().flex().justify_end().child(legend));
        Some(body.into_any_element())
    }
}
