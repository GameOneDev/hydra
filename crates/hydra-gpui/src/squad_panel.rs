//! Fork: the Come2play squad in the title bar: a pill beside the online
//! friends ([`pill`]) and, under it, a panel with the people, the invitation
//! and what to do next. Without a squad the pill opens the squad page, where
//! one is started or joined; in a build without Come2play there is neither.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, Entity, FocusHandle, FontWeight, Global,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Render,
    SharedString, Size, Styled, Window, canvas, div, prelude::*, px, svg,
};
use hydra_core::come2play::{Phase, Squad};

use crate::app::{tr, tr_count, tr_with};
use crate::assets::icon;
use crate::components::button::{ButtonTheme, button};
use crate::components::menu_surface::{self, Align, Motion};
use crate::components::toast;
use crate::services::come2play::{self, Here};
use crate::theme::{self, hex, white};

const WIDTH: f32 = 300.0;
/// Under this the pill is its icon alone.
const NARROW: f32 = 1180.0;

thread_local! {
    /// The pill's bounds, from its last frame (window coordinates).
    static ANCHOR: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

struct Open {
    motion: Motion,
    size: Rc<Cell<Option<Size<Pixels>>>>,
}

pub struct SquadPanel {
    open: Option<Open>,
    focus: FocusHandle,
}

struct PanelGlobal(Entity<SquadPanel>);

impl Global for PanelGlobal {}

pub fn install(cx: &mut App) {
    if !come2play::enabled() {
        return;
    }
    let entity = cx.new(|cx| SquadPanel {
        open: None,
        focus: cx.focus_handle(),
    });
    cx.set_global(PanelGlobal(entity.clone()));
    // the service comes up later than the panel
    cx.defer(move |cx| {
        if let Some(squad) = come2play::entity(cx) {
            entity.update(cx, |_, cx| {
                cx.observe(&squad, |_, _, cx| cx.notify()).detach();
            });
        }
    });
}

pub fn entity(cx: &App) -> Option<Entity<SquadPanel>> {
    cx.try_global::<PanelGlobal>().map(|g| g.0.clone())
}

/// What the pill says about a squad.
fn pill_text(squad: &Squad) -> SharedString {
    if let Some(game) = &squad.game {
        return tr_with(
            "come2play.pill_chosen",
            &[
                ("title", game.title.as_str().into()),
                ("have", (squad.have() as i64).into()),
                ("total", (squad.members.len() as i64).into()),
            ],
        );
    }
    if squad.phase == Phase::Lobby {
        return tr_count("come2play.pill_lobby", squad.players as f64, &[]);
    }
    let done = squad.me().map_or(0, |me| me.swiped);
    let progress = tr_with(
        "come2play.pill_swiping",
        &[
            ("done", (done as i64).into()),
            ("total", (squad.deck.total as i64).into()),
        ],
    );
    if squad.deck.matches == 0 {
        return progress;
    }
    let matches = tr_count("come2play.pill_matches", squad.deck.matches as f64, &[]);
    format!("{progress} · {matches}").into()
}

/// The pill, or None in a build without Come2play.
pub fn pill(window: &Window, cx: &App) -> Option<impl IntoElement> {
    let state = come2play::entity(cx)?;
    let state = state.read(cx);
    let in_squad = state.in_squad();
    let invited = state
        .account
        .as_ref()
        .is_some_and(|a| !a.invites.is_empty());
    let text = match &state.squad {
        Some(squad) => pill_text(squad),
        None if in_squad => tr("come2play.squad"),
        None => tr("come2play.pill_idle"),
    };
    let narrow = f32::from(window.viewport_size().width) < NARROW;
    let open = entity(cx).is_some_and(|p| p.read(cx).is_open());
    let el = div()
        .id("title-bar-squad")
        .relative()
        .occlude()
        .map(crate::components::focus::keyboard_button)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .mr(px(4.))
        .px(px(6.))
        .h(px(24.))
        .max_w(px(180.))
        .rounded(px(4.))
        .text_size(px(theme::SMALL_SIZE))
        .cursor_pointer()
        .text_color(hex(if in_squad { theme::MUTED } else { theme::BODY }))
        .when(in_squad || open, |d| {
            d.bg(white(if open { 0.14 } else { 0.07 }))
        })
        .hover(|s| s.bg(white(0.1)))
        .child(
            div()
                .relative()
                .flex_none()
                .child(
                    svg()
                        .path(icon("people"))
                        .size(px(14.))
                        .text_color(hex(if in_squad { theme::MUTED } else { theme::BODY })),
                )
                .when(invited, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(px(-3.))
                            .top(px(-2.))
                            .size(px(7.))
                            .rounded(px(4.))
                            .bg(hex(theme::BRAND_TEAL)),
                    )
                }),
        )
        .when(!narrow, |d| {
            d.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text.clone()),
            )
        })
        .child(
            canvas(|b, _, _| ANCHOR.with(|a| a.set(Some(b))), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .on_click(move |_, _, cx| {
            if in_squad {
                come2play::refresh(cx);
                if let Some(panel) = entity(cx) {
                    panel.update(cx, |p, cx| p.toggle(cx));
                }
            } else {
                crate::shell::navigate("/squad", cx);
            }
        });
    Some(if narrow && !open {
        crate::components::tooltip::attach(
            el,
            "title-bar-squad",
            text,
            crate::components::tooltip::Place::Bottom,
        )
        .into_any_element()
    } else {
        el.into_any_element()
    })
}

/// Copies the squad's address, which is the invitation.
pub fn copy_invitation(cx: &mut App) {
    let url = come2play::entity(cx)
        .and_then(|s| s.read(cx).squad.as_ref().map(|squad| squad.url.clone()));
    if let Some(url) = url {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        toast::success(tr("come2play.copied"), cx);
    }
}

/// The people of the squad: a name, and how far each is.
pub fn people(squad: &Squad, removable: bool) -> impl IntoElement + use<> {
    let choosing = squad.game.is_none();
    let hosting = squad.hosting();
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .children(squad.members.iter().map(|m| {
            let mine = squad.you.as_deref() == Some(&m.id);
            let role = match (mine, m.host) {
                (true, _) => Some("come2play.you"),
                (_, true) => Some("come2play.host"),
                _ => None,
            };
            let state = match (choosing, squad.phase == Phase::Lobby) {
                (true, true) => None,
                (true, false) => Some(tr_with(
                    "come2play.swiped",
                    &[
                        ("done", (m.swiped as i64).into()),
                        ("total", (squad.deck.total as i64).into()),
                    ],
                )),
                _ if m.have => Some(tr("come2play.has_it")),
                _ => Some(tr("come2play.waiting")),
            };
            let done = if choosing {
                squad.deck.total > 0 && m.swiped >= squad.deck.total
            } else {
                m.have
            };
            let id = m.id.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .text_size(px(theme::HINT_SIZE))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(hex(theme::MUTED))
                        .child(m.name.clone()),
                )
                .children(role.map(|key| {
                    div()
                        .flex_none()
                        .text_color(hex(theme::SUBTLE))
                        .child(tr(key))
                }))
                .child(div().flex_1())
                .children(state.map(|text| {
                    div()
                        .flex_none()
                        .text_color(hex(if done {
                            theme::BRAND_TEAL
                        } else {
                            theme::SUBTLE
                        }))
                        .child(text)
                }))
                .when(removable && hosting && !mine, |d| {
                    let name = m.name.clone();
                    d.child(crate::components::tooltip::attach(
                        crate::components::focus::keyboard_button(
                            div()
                                .id(SharedString::from(format!("squad-remove-{id}")))
                                .flex_none()
                                .p(px(4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(white(0.1)))
                                .child(
                                    svg()
                                        .path(icon("x-12"))
                                        .size(px(12.))
                                        .text_color(hex(theme::SUBTLE)),
                                ),
                        )
                        .on_click(move |_, _, cx| {
                            let action = hydra_core::come2play::Action::Remove(id.clone());
                            come2play::act(action, cx);
                        }),
                        format!("squad-remove-{}", m.id),
                        tr_with("come2play.kick", &[("name", name.into())]),
                        crate::components::tooltip::Place::Top,
                    ))
                })
        }))
}

impl SquadPanel {
    fn is_open(&self) -> bool {
        self.open.as_ref().is_some_and(|o| !o.motion.closing())
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.is_open() {
            self.close(cx);
            return;
        }
        let motion = if theme::reduced_motion() {
            Motion::shown()
        } else {
            Motion::opening(Instant::now())
        };
        self.open = Some(Open {
            motion,
            size: Rc::new(Cell::new(None)),
        });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut().filter(|o| !o.motion.closing()) {
            if theme::reduced_motion() {
                self.open = None;
            } else {
                open.motion.close(Instant::now());
            }
            cx.notify();
        }
    }

    fn content(
        &self,
        squad: &Squad,
        offline: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let ready = squad.game.as_ref().map(come2play::here);
        let game_path = squad.game.as_ref().and_then(come2play::game_path);
        let action = |id, theme, text: SharedString| button(id, theme).small(true).label(text);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(10.))
            .child(
                div()
                    .text_size(px(theme::HINT_SIZE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(theme::MUTED))
                    .child(match &squad.game {
                        Some(game) => game.title.clone().into(),
                        None => tr("come2play.people"),
                    }),
            )
            .child(people(squad, false))
            .when(offline, |d| {
                d.child(
                    div()
                        .text_size(px(theme::SMALL_SIZE))
                        .text_color(hex(theme::WARNING))
                        .child(tr("come2play.offline")),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(match (ready, game_path) {
                        (Some(Here::Ready), _) => Some(
                            action(
                                "squad-panel-play",
                                ButtonTheme::Primary,
                                tr("come2play.play"),
                            )
                            .on_click(cx.listener(
                                |p: &mut Self, _, _, cx| {
                                    p.close(cx);
                                    cx.defer(come2play::play);
                                },
                            )),
                        ),
                        (Some(_), Some(path)) => Some(
                            action(
                                "squad-panel-game",
                                ButtonTheme::Primary,
                                tr("come2play.open_in_hydra"),
                            )
                            .on_click(cx.listener(
                                move |p: &mut Self, _, _, cx| {
                                    p.close(cx);
                                    crate::shell::navigate(path.clone(), cx);
                                },
                            )),
                        ),
                        _ => None,
                    })
                    .child(
                        action(
                            "squad-panel-open",
                            if ready.is_some() {
                                ButtonTheme::Outline
                            } else {
                                ButtonTheme::Primary
                            },
                            tr("come2play.open_squad"),
                        )
                        .on_click(cx.listener(|p: &mut Self, _, _, cx| {
                            p.close(cx);
                            crate::shell::navigate("/squad", cx);
                        })),
                    )
                    .child(
                        action(
                            "squad-panel-copy",
                            ButtonTheme::Outline,
                            tr("come2play.copy_link"),
                        )
                        .on_click(|_, _, cx| copy_invitation(cx)),
                    )
                    .child(
                        action(
                            "squad-panel-leave",
                            ButtonTheme::Outline,
                            tr("come2play.leave"),
                        )
                        .on_click(cx.listener(|p: &mut Self, _, _, cx| {
                            p.close(cx);
                            cx.defer(come2play::leave);
                        })),
                    ),
            )
    }
}

impl Render for SquadPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if self.open.as_ref().is_some_and(|o| o.motion.finished(now)) {
            self.open = None;
        }
        let squad = come2play::entity(cx).and_then(|s| {
            let s = s.read(cx);
            s.squad.clone().map(|squad| (squad, s.offline))
        });
        // the squad ended: so does its panel
        if squad.is_none() {
            self.open = None;
        }
        let (Some(open), Some(anchor), Some((squad, offline))) =
            (self.open.as_ref(), ANCHOR.with(Cell::get), squad)
        else {
            return div().into_any_element();
        };
        let closing = open.motion.closing();
        let t = open.motion.value(now);
        if open.motion.running(now) {
            window.request_animation_frame();
        }
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let size = open.size.get();
        let height = size.map_or(0.0, |s| f32::from(s.height));
        let place = menu_surface::below_trigger(anchor, WIDTH, height, Align::Start, vw, vh);
        let size_cell = open.size.clone();
        let content = self.content(&squad, offline, cx);
        let panel = menu_surface::surface(
            "squad-panel",
            if size.is_some() { t } else { 0.0 },
            closing,
            place.origin,
        )
        .absolute()
        .left(px(place.x))
        .top(px(place.y))
        .w(px(WIDTH))
        .when(!closing, |d| {
            d.occlude()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|p: &mut Self, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        p.close(cx);
                        cx.stop_propagation();
                    }
                }))
                .on_mouse_down_out(
                    cx.listener(|p: &mut Self, ev: &gpui::MouseDownEvent, _, cx| {
                        // the pill's own click closes it
                        if !ANCHOR
                            .with(Cell::get)
                            .is_some_and(|a| a.contains(&ev.position))
                        {
                            p.close(cx);
                        }
                    }),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        })
        .child(content)
        .child(
            canvas(
                move |b, _, _| {
                    if size_cell.get() != Some(b.size) {
                        size_cell.set(Some(b.size));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        if size.is_none() {
            window.request_animation_frame();
            cx.notify();
        }
        div()
            .id("squad-panel-layer")
            .absolute()
            .inset_0()
            .child(panel)
            .into_any_element()
    }
}
