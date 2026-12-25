//! Fork: `/squad`, a Come2play squad from the invitation to the game: start
//! or join one, wait for the others, swipe the cards, see what everyone
//! likes, and launch the chosen game. The state and everything it does are
//! in [`crate::services::come2play`]; the page only draws it.
//!
//! A card is thrown by dragging it, by its buttons, or with the arrow keys
//! while the page (not a text field) has the focus.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement, Render, ScrollWheelEvent, SharedString, Styled, StyledImage, Window, div, img,
    prelude::*, px, svg,
};
use gpui_elements::editable_text::EditableTextState;
use hydra_core::come2play::{self as core, Action, Card, Cards, Phase, Squad};

use crate::app::{self, tr, tr_count, tr_with};
use crate::assets::icon;
use crate::components::button::{Button, ButtonTheme, button};
use crate::components::text_field::{FieldTheme, text_field, text_state};
use crate::components::{ScrollArea, toast};
use crate::services::come2play::{self, Come2play, Entry, Here};
use crate::squad_panel;
use crate::theme::{self, hex, white};

const CARD_WIDTH: f32 = 480.0;
/// Steam's header: 460 x 215.
const CARD_IMAGE: f32 = CARD_WIDTH * 215.0 / 460.0;
const SIDE_WIDTH: f32 = 320.0;
/// Under this the side column goes below the cards.
const ONE_COLUMN: f32 = 860.0;
/// How far a card has to be dragged to count.
const THROW: f32 = 110.0;
const FLING: Duration = Duration::from_millis(180);

/// A card on its way off the table.
struct Fling {
    card: Card,
    like: bool,
    from: f32,
    at: Instant,
}

pub struct SquadPage {
    code: Entity<EditableTextState>,
    message: Entity<EditableTextState>,
    focus: FocusHandle,
    scroll: ScrollArea,
    /// The drag's start, and how far it went.
    drag: Option<(f32, f32)>,
    fling: Option<Fling>,
    /// The votes given here, for Undo.
    thrown: Vec<String>,
}

impl SquadPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        if let Some(state) = come2play::entity(cx) {
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
        }
        let (code, message) = (text_state(cx), text_state(cx));
        SquadPage {
            code,
            message,
            focus: cx.focus_handle(),
            scroll: ScrollArea::new(),
            drag: None,
            fling: None,
            thrown: Vec::new(),
        }
    }

    /// The route opened; `code` comes from an invitation and only fills the
    /// field.
    pub fn open(&mut self, code: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        come2play::refresh(cx);
        come2play::refresh_account(cx);
        let Some(code) = code.and_then(core::parse_code) else {
            return;
        };
        self.code.update(cx, |t, cx| t.emplace(&code, cx));
        // already in another squad: the question comes at once
        if come2play::entity(cx).is_some_and(|s| s.read(cx).in_squad()) {
            come2play::enter(Entry::Join(code), cx);
        }
    }

    fn join_typed(&mut self, cx: &mut Context<Self>) {
        let typed = self.code.read(cx).as_str().to_string();
        match core::parse_code(&typed) {
            Some(code) => come2play::enter(Entry::Join(code), cx),
            None if typed.trim().is_empty() => {}
            None => toast::warning(tr("come2play.join_invalid"), cx),
        }
    }

    fn say_typed(&mut self, cx: &mut Context<Self>) {
        let text = self.message.read(cx).as_str().trim().to_string();
        if !text.is_empty() {
            come2play::act(Action::Say(text), cx);
            self.message.update(cx, |t, cx| t.emplace("", cx));
        }
    }

    /// Votes on the card on top and throws it off the table.
    fn vote(&mut self, like: bool, cx: &mut Context<Self>) {
        let top = come2play::entity(cx).and_then(|s| {
            let cards = s.read(cx).cards.clone()?;
            cards.next().cloned()
        });
        let from = self.drag.take().map_or(0.0, |(_, dx)| dx);
        let Some(card) = top else { return };
        self.thrown.push(card.slug.clone());
        come2play::act(Action::Vote(card.slug.clone(), Some(like)), cx);
        if !theme::reduced_motion() {
            self.fling = Some(Fling {
                card,
                like,
                from,
                at: Instant::now(),
            });
        }
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(slug) = self.thrown.pop() {
            self.fling = None;
            come2play::act(Action::Vote(slug, None), cx);
        }
    }

    fn key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // the chat's own arrows move its cursor
        if !self.focus.is_focused(window) {
            return;
        }
        match ev.keystroke.key.as_str() {
            "left" => self.vote(false, cx),
            "right" => self.vote(true, cx),
            "backspace" => self.undo(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- without a squad --------------------------------------------------

    fn render_start(&self, state: &Come2play, cx: &Context<Self>) -> AnyElement {
        let session = app::session(cx).read(cx);
        // a connected account comes under its own name, said further down
        let name = if state.connected() {
            None
        } else if session.signed_in {
            Some(tr_with(
                "come2play.name_note",
                &[("name", session.display_name.to_string().into())],
            ))
        } else {
            Some(tr("come2play.name_note_guest"))
        };
        let start = if state.entering {
            "come2play.starting"
        } else {
            "come2play.start"
        };
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .max_w(px(640.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(title(tr("come2play.title")))
                    .child(body(tr("come2play.intro"))),
            )
            .children(self.render_invites(state))
            .child(
                section(None)
                    .child(
                        div().flex().child(
                            button("squad-start", ButtonTheme::Primary)
                                .disabled(state.entering)
                                .label(tr(start))
                                .on_click(|_, _, cx| come2play::enter(Entry::Create, cx)),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(small(tr("come2play.join_label")))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .on_action(cx.listener(
                                        |p: &mut Self,
                                         _: &gpui_elements::editable_text::actions::Enter,
                                         _,
                                         cx| {
                                            p.join_typed(cx)
                                        },
                                    ))
                                    .child(div().flex_1().child(text_field(
                                        "squad-code",
                                        &self.code,
                                        tr("come2play.join_placeholder"),
                                        FieldTheme::Dark,
                                    )))
                                    .child(
                                        button("squad-join", ButtonTheme::Outline)
                                            .disabled(state.entering)
                                            .label(tr("come2play.join"))
                                            .on_click(cx.listener(|p: &mut Self, _, _, cx| {
                                                p.join_typed(cx)
                                            })),
                                    ),
                            ),
                    )
                    .children(name.map(small)),
            )
            .children(render_crews(state))
            .child(render_account(state))
            .into_any_element()
    }

    fn render_invites(&self, state: &Come2play) -> Option<impl IntoElement> {
        let here = state.code().map(str::to_string);
        let invites: Vec<_> = state
            .account
            .as_ref()?
            .invites
            .iter()
            .filter(|i| here.as_deref() != Some(&i.squad))
            .cloned()
            .collect();
        (!invites.is_empty()).then(|| {
            section(Some(tr("come2play.invites"))).children(invites.into_iter().map(|i| {
                let (code, from) = (i.squad.clone(), i.from.id.clone());
                row(tr_with(
                    "come2play.invited_by",
                    &[("name", i.from.name.as_str().into())],
                ))
                .child(
                    action(
                        format!("squad-invite-{from}"),
                        ButtonTheme::Primary,
                        "come2play.join",
                    )
                    .on_click(move |_, _, cx| come2play::enter(Entry::Join(code.clone()), cx)),
                )
                .child(
                    action(
                        format!("squad-dismiss-{from}"),
                        ButtonTheme::Outline,
                        "come2play.dismiss",
                    )
                    .on_click(move |_, _, cx| come2play::dismiss_invite(from.clone(), cx)),
                )
            }))
        })
    }

    // ---- in a squad -------------------------------------------------------

    fn render_squad(
        &mut self,
        state: &Come2play,
        squad: &Squad,
        width: f32,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let main = match (&squad.game, squad.phase) {
            (Some(_), _) => self.render_chosen(state, squad),
            (None, Phase::Lobby) => self.render_lobby(state, squad),
            _ => self.render_cards(state, squad, window, cx),
        };
        let side = self.render_side(state, squad, cx);
        let one = width < ONE_COLUMN;
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(self.render_header(state, squad))
            .children(self.render_invites(state))
            .child({
                let main = div().flex_1().min_w_0().child(main);
                let side = div().flex_none().child(side);
                let columns = div().flex().gap(px(24.));
                if one {
                    columns.flex_col().child(main).child(side.w_full())
                } else {
                    // drawn last, so a dragged card goes over the side
                    columns
                        .flex_row_reverse()
                        .child(side.w(px(SIDE_WIDTH)))
                        .child(main)
                }
            })
            .into_any_element()
    }

    fn render_header(&self, state: &Come2play, squad: &Squad) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(title(tr("come2play.squad")))
            .child(
                div()
                    .text_size(px(20.))
                    .text_color(hex(theme::SUBTLE))
                    .child(squad.code.clone()),
            )
            .child(div().flex_1())
            .when(state.offline, |d| {
                d.child(
                    div()
                        .text_size(px(theme::SMALL_SIZE))
                        .text_color(hex(theme::WARNING))
                        .child(tr("come2play.offline")),
                )
            })
            .child(
                action("squad-copy", ButtonTheme::Outline, "come2play.copy_link")
                    .on_click(|_, _, cx| squad_panel::copy_invitation(cx)),
            )
            .child(
                action(
                    "squad-browser",
                    ButtonTheme::Outline,
                    "come2play.open_browser",
                )
                .on_click(|_, _, cx| come2play::open_in_browser(cx)),
            )
            .child(
                action("squad-leave", ButtonTheme::Outline, "come2play.leave")
                    .on_click(|_, _, cx| come2play::leave(cx)),
            )
    }

    fn render_lobby(&self, state: &Come2play, squad: &Squad) -> AnyElement {
        let hosting = squad.hosting();
        let room = squad.settings.place == "room";
        let place = |id: &'static str, value: &'static str, key: &'static str| {
            let on = (value == "room") == room;
            action(
                id,
                if on {
                    ButtonTheme::Primary
                } else {
                    ButtonTheme::Outline
                },
                key,
            )
            .on_click(move |_, _, cx| come2play::act(Action::Place(value), cx))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(if hosting {
                section(None)
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(place("squad-online", "online", "come2play.where_online"))
                            .child(place("squad-room", "room", "come2play.where_room")),
                    )
                    .child(row(tr("come2play.extra")).child(stepper(squad.settings.extra)))
                    .child(
                        div().flex().child(
                            button("squad-swipe", ButtonTheme::Primary)
                                .label(tr("come2play.start_swiping"))
                                .on_click(|_, _, cx| come2play::act(Action::Start, cx)),
                        ),
                    )
            } else {
                section(None).child(body(tr("come2play.wait_host")))
            })
            .children(render_friends(state, squad))
            .into_any_element()
    }

    fn render_cards(
        &mut self,
        state: &Come2play,
        squad: &Squad,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(cards) = state.cards.clone() else {
            return body(tr("come2play.loading_cards")).into_any_element();
        };
        let now = Instant::now();
        if self.fling.as_ref().is_some_and(|f| now - f.at >= FLING) {
            self.fling = None;
        }
        if self.fling.is_some() {
            window.request_animation_frame();
            crate::shell::animating();
        }
        let seen = cards
            .cards
            .iter()
            .filter(|c| cards.votes.contains_key(&c.slug))
            .count();
        let dx = self.drag.map_or(0.0, |(_, dx)| dx);
        let table = div().relative().w_full().max_w(px(CARD_WIDTH));
        let table = match cards.next() {
            Some(card) => {
                let after = following(&cards, card);
                table
                    // the one under it, seen while the top one moves
                    .when_some(after.filter(|_| dx != 0.0), |d, next| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .child(card_face(next, state))
                                .opacity(0.5),
                        )
                    })
                    .child(
                        div()
                            .id("squad-card")
                            .relative()
                            .left(px(dx))
                            .cursor_grab()
                            .child(card_face(card, state))
                            .when(dx.abs() > 24.0, |d| d.child(verdict(dx > 0.0)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|p: &mut Self, ev: &MouseDownEvent, window, cx| {
                                    p.focus.focus(window, cx);
                                    p.drag = Some((f32::from(ev.position.x), 0.0));
                                }),
                            ),
                    )
            }
            None => table.child(render_done(squad)),
        };
        let table = table.children(self.fling.as_ref().map(|f| {
            let t = ((now - f.at).as_secs_f32() / FLING.as_secs_f32()).clamp(0.0, 1.0);
            let to = if f.like {
                CARD_WIDTH * 0.8
            } else {
                -CARD_WIDTH * 0.8
            };
            div()
                .absolute()
                .top_0()
                .w_full()
                .left(px(f.from + (to - f.from) * t))
                .opacity(1.0 - t)
                .child(card_face(&f.card, state))
                .child(verdict(f.like))
        }));
        let more = cards.next().is_some();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .child(small(tr_with(
                "come2play.card_n",
                &[
                    ("n", ((seen + 1).min(cards.cards.len()) as i64).into()),
                    ("total", (cards.cards.len() as i64).into()),
                ],
            )))
            .child(table)
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        button("squad-nope", ButtonTheme::Outline)
                            .disabled(!more)
                            .glyph("thumbs-down", 16.)
                            .label(tr("come2play.nope"))
                            .on_click(cx.listener(|p: &mut Self, _, _, cx| p.vote(false, cx))),
                    )
                    .child(
                        button("squad-undo", ButtonTheme::Outline)
                            .disabled(self.thrown.is_empty())
                            .label(tr("come2play.undo"))
                            .on_click(cx.listener(|p: &mut Self, _, _, cx| p.undo(cx))),
                    )
                    .child(
                        button("squad-like", ButtonTheme::Primary)
                            .disabled(!more)
                            .glyph("thumbs-up", 16.)
                            .label(tr("come2play.like"))
                            .on_click(cx.listener(|p: &mut Self, _, _, cx| p.vote(true, cx))),
                    ),
            )
            .when(more, |d| d.child(small(tr("come2play.swipe_hint"))))
            .into_any_element()
    }

    fn render_chosen(&self, state: &Come2play, squad: &Squad) -> AnyElement {
        let Some(game) = &squad.game else {
            return div().into_any_element();
        };
        let here = come2play::here(game);
        let have = squad.me().is_some_and(|m| m.have);
        let path = come2play::game_path(game);
        let ask = here == Here::Ready && come2play::share_library().is_none();
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(small(tr("come2play.chosen")))
            .child(
                div()
                    .w_full()
                    .max_w(px(CARD_WIDTH))
                    .child(picture(game.image.as_deref(), state)),
            )
            .child(title(game.title.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(here == Here::Ready, |d| {
                        d.child(
                            button("squad-play", ButtonTheme::Primary)
                                .glyph("play", 16.)
                                .label(tr("come2play.play"))
                                .on_click(|_, _, cx| come2play::play(cx)),
                        )
                    })
                    .children(path.map(|path| {
                        let look = if here == Here::Ready {
                            ButtonTheme::Outline
                        } else {
                            ButtonTheme::Primary
                        };
                        button("squad-game", look)
                            .label(tr("come2play.open_in_hydra"))
                            .on_click(move |_, _, cx| crate::shell::navigate(path.clone(), cx))
                    }))
                    .child(
                        button("squad-have", ButtonTheme::Outline)
                            .when_have(have)
                            .label(tr("come2play.have_it"))
                            .on_click(move |_, _, cx| come2play::act(Action::Have(!have), cx)),
                    )
                    .when(squad.hosting(), |d| {
                        d.child(
                            button("squad-back", ButtonTheme::Outline)
                                .label(tr("come2play.back_to_cards"))
                                .on_click(|_, _, cx| come2play::act(Action::Choose(None), cx)),
                        )
                    }),
            )
            .when(here == Here::Unknown, |d| {
                d.child(small(tr("come2play.not_on_hydra")))
            })
            .child(small(tr_with(
                "come2play.have_count",
                &[
                    ("have", (squad.have() as i64).into()),
                    ("total", (squad.members.len() as i64).into()),
                ],
            )))
            .when(ask, |d| {
                d.child(
                    section(None).child(body(tr("come2play.share_ask"))).child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                action(
                                    "squad-share-yes",
                                    ButtonTheme::Primary,
                                    "come2play.share_yes",
                                )
                                .on_click(|_, _, cx| come2play::set_share_library(true, cx)),
                            )
                            .child(
                                action(
                                    "squad-share-no",
                                    ButtonTheme::Outline,
                                    "come2play.share_no",
                                )
                                .on_click(|_, _, cx| come2play::set_share_library(false, cx)),
                            ),
                    ),
                )
            })
            .children(game.catch.as_ref().map(|c| {
                section(Some(tr("come2play.before")))
                    .child(body(c.text.clone()))
                    .children(c.steps.iter().enumerate().map(|(i, step)| {
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(small(format!("{}.", i + 1)))
                            .child(div().flex_1().min_w_0().child(body(step.clone())))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(c.install.as_ref().map(|i| {
                                let url = i.url.clone();
                                button("squad-install", ButtonTheme::Primary)
                                    .small(true)
                                    .label(i.label.clone())
                                    .on_click(move |_, _, _| come2play::open_link(&url))
                            }))
                            .children(c.page.clone().map(|url| {
                                let name = host_of(&url);
                                button("squad-mod-page", ButtonTheme::Outline)
                                    .small(true)
                                    .label(name)
                                    .on_click(move |_, _, _| come2play::open_link(&url))
                            })),
                    )
            }))
            .when(!game.stores.is_empty() && here != Here::Ready, |d| {
                d.child(section(Some(tr("come2play.stores"))).child(
                    div().flex().flex_wrap().gap(px(8.)).children(
                        game.stores.iter().enumerate().map(|(i, store)| {
                            let url = store.url.clone();
                            button(("squad-store", i), ButtonTheme::Outline)
                                .small(true)
                                .label(store.name.clone())
                                .on_click(move |_, _, _| come2play::open_link(&url))
                        }),
                    ),
                ))
            })
            .into_any_element()
    }

    fn render_side(&self, state: &Come2play, squad: &Squad, cx: &Context<Self>) -> AnyElement {
        let swiping = squad.game.is_none() && squad.phase == Phase::Swiping;
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(section(Some(tr("come2play.people"))).child(squad_panel::people(squad, true)))
            .when(swiping, |d| d.child(render_matches(state, squad)))
            .when(squad.phase != Phase::Lobby, |d| {
                d.children(render_friends(state, squad))
            })
            .child(
                section(Some(tr("come2play.chat")))
                    .children(state.chat.iter().rev().take(12).rev().map(|line| {
                        div()
                            .text_size(px(theme::HINT_SIZE))
                            .child(
                                div()
                                    .text_color(hex(theme::SUBTLE))
                                    .text_size(px(theme::SMALL_SIZE))
                                    .child(line.name.clone()),
                            )
                            .child(div().text_color(hex(theme::BODY)).child(line.text.clone()))
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .on_action(cx.listener(
                                |p: &mut Self,
                                 _: &gpui_elements::editable_text::actions::Enter,
                                 _,
                                 cx| p.say_typed(cx),
                            ))
                            .child(div().flex_1().min_w_0().child(text_field(
                                "squad-message",
                                &self.message,
                                tr("come2play.chat_placeholder"),
                                FieldTheme::Dark,
                            )))
                            .child(
                                button("squad-send", ButtonTheme::Outline)
                                    .label(tr("come2play.send"))
                                    .on_click(
                                        cx.listener(|p: &mut Self, _, _, cx| p.say_typed(cx)),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

// ---- pieces ---------------------------------------------------------------

trait WhenHave {
    fn when_have(self, have: bool) -> Self;
}

impl WhenHave for Button {
    /// A tick in front of a said "I have it".
    fn when_have(self, have: bool) -> Self {
        if have { self.glyph("check", 14.) } else { self }
    }
}

fn title(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(24.))
        .font_weight(FontWeight::BOLD)
        .text_color(hex(theme::MUTED))
        .child(text.into())
}

fn body(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(theme::BODY_SIZE))
        .text_color(hex(theme::BODY))
        .child(text.into())
}

fn small(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(theme::SMALL_SIZE))
        .text_color(hex(theme::SUBTLE))
        .child(text.into())
}

fn section(heading: Option<SharedString>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(16.))
        .rounded(px(8.))
        .border_1()
        .border_color(white(0.08))
        .bg(hex(theme::DARK_BACKGROUND))
        .children(heading.map(|text| {
            div()
                .text_size(px(theme::BODY_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(theme::MUTED))
                .child(text)
        }))
}

fn row(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().min_w_0().child(body(text)))
}

fn action(id: impl Into<SharedString>, look: ButtonTheme, key: &str) -> Button {
    button(id.into(), look).small(true).label(tr(key))
}

/// People who play without a device of their own.
fn stepper(extra: u32) -> impl IntoElement {
    let step = |id: &'static str, glyph: &'static str, to: Option<u32>| {
        button(id, ButtonTheme::Outline)
            .small(true)
            .disabled(to.is_none())
            .label(glyph)
            .on_click(move |_, _, cx| {
                if let Some(to) = to {
                    come2play::act(Action::Extra(to), cx);
                }
            })
    };
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(step("squad-fewer", "−", extra.checked_sub(1)))
        .child(body(extra.to_string()))
        .child(step("squad-more", "+", (extra < 15).then_some(extra + 1)))
}

fn picture(url: Option<&str>, state: &Come2play) -> impl IntoElement {
    div()
        .w_full()
        .h(px(CARD_IMAGE))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(white(0.05))
        .children(state.image(url).map(|image| {
            img(image)
                .size_full()
                .rounded(px(8.))
                .object_fit(ObjectFit::Cover)
        }))
}

fn card_face(card: &Card, state: &Come2play) -> gpui::Div {
    let facts = [
        Some(card.meta.clone()),
        card.price.clone(),
        card.rating.clone(),
    ];
    let facts: Vec<String> = facts
        .into_iter()
        .flatten()
        .filter(|f| !f.is_empty())
        .collect();
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(10.))
        .border_1()
        .border_color(white(0.1))
        .bg(hex(0x181818))
        .shadow_lg()
        .child(picture(card.image.as_deref(), state))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(16.))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hex(theme::MUTED))
                        .child(card.title.clone()),
                )
                .child(small(facts.join(" · ")))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(chip(
                            card.tag.clone(),
                            if card.ready {
                                theme::BRAND_TEAL
                            } else {
                                theme::WARNING
                            },
                        ))
                        .children(
                            card.genres
                                .iter()
                                .take(3)
                                .map(|genre| chip(genre.clone(), theme::SUBTLE)),
                        ),
                )
                .children(card.text.clone().map(|text| {
                    // one height for every card, so the buttons stay put
                    div()
                        .w_full()
                        .h(px(63.))
                        .overflow_hidden()
                        .line_height(px(21.))
                        .child(body(text).w_full().line_clamp(3).text_ellipsis())
                }))
                .child(small(card.how.clone())),
        )
}

fn chip(text: String, color: u32) -> impl IntoElement {
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(theme::with_alpha(hex(color), 0.16))
        .text_size(px(theme::TINY_SIZE))
        .text_color(hex(if color == theme::SUBTLE {
            theme::BODY
        } else {
            color
        }))
        .child(text)
}

/// "Like" or "Nope" over a card on the move.
fn verdict(like: bool) -> impl IntoElement {
    let color = if like {
        theme::BRAND_TEAL
    } else {
        theme::ERROR
    };
    div()
        .absolute()
        .top(px(16.))
        .map(|d| {
            if like {
                d.left(px(16.))
            } else {
                d.right(px(16.))
            }
        })
        .size(px(48.))
        .rounded(px(24.))
        .bg(hex(color))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(icon(if like {
                    "thumbs-up-fill"
                } else {
                    "thumbs-down-fill"
                }))
                .size(px(24.))
                .text_color(gpui::white()),
        )
}

/// The card after `top` still without a vote.
fn following<'a>(cards: &'a Cards, top: &Card) -> Option<&'a Card> {
    cards
        .cards
        .iter()
        .filter(|c| !cards.votes.contains_key(&c.slug))
        .find(|c| c.slug != top.slug)
}

fn render_done(squad: &Squad) -> impl IntoElement {
    let all = squad.members.iter().all(|m| m.swiped >= squad.deck.total);
    let text = match (all, squad.deck.matches) {
        (true, 0) => tr("come2play.done_none"),
        (true, _) => SharedString::default(),
        _ => tr("come2play.done_text"),
    };
    section(Some(tr("come2play.done_title"))).child(body(text))
}

fn render_matches(state: &Come2play, squad: &Squad) -> impl IntoElement {
    let hosting = squad.hosting();
    let name = |slug: &str| {
        let card = state.cards.as_ref().and_then(|cards| cards.card(slug));
        card.map(|card| card.title.clone())
    };
    let drawn = squad.draw.as_ref().and_then(|d| {
        Some(tr_with(
            "come2play.drawn",
            &[
                ("by", d.by.as_str().into()),
                ("title", name(&d.slug)?.into()),
            ],
        ))
    });
    section(Some(tr("come2play.matches")))
        .when(squad.deck.matches == 0, |d| {
            d.child(small(tr("come2play.no_matches")))
        })
        .children(squad.deck.matched.iter().filter_map(|slug| {
            let chosen = slug.clone();
            Some(row(name(slug)?).when(hosting, |d| {
                d.child(
                    action(
                        format!("squad-choose-{slug}"),
                        ButtonTheme::Outline,
                        "come2play.play_this",
                    )
                    .on_click(move |_, _, cx| {
                        come2play::act(Action::Choose(Some(chosen.clone())), cx)
                    }),
                )
            }))
        }))
        .children(drawn.map(small))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .when(squad.deck.matches > 1, |d| {
                    d.child(
                        action("squad-draw", ButtonTheme::Outline, "come2play.draw")
                            .on_click(|_, _, cx| come2play::act(Action::Draw, cx)),
                    )
                })
                .when(hosting, |d| {
                    d.child(
                        action("squad-redeal", ButtonTheme::Outline, "come2play.redeal")
                            .on_click(|_, _, cx| come2play::act(Action::Redeal, cx)),
                    )
                }),
        )
}

/// Friends to ask in, with a connected account.
fn render_friends(state: &Come2play, squad: &Squad) -> Option<impl IntoElement> {
    let friends = &state.account.as_ref()?.friends;
    let friends: Vec<_> = friends
        .iter()
        .filter(|f| !squad.members.iter().any(|m| m.name == f.name))
        .cloned()
        .collect();
    (!friends.is_empty()).then(|| {
        section(Some(tr("come2play.invite_friends"))).children(friends.into_iter().map(|f| {
            row(f.name.clone()).child(
                action(
                    format!("squad-ask-{}", f.id),
                    ButtonTheme::Outline,
                    "come2play.invite",
                )
                .on_click(move |_, _, cx| come2play::invite(f.id.clone(), &f.name, cx)),
            )
        }))
    })
}

fn render_crews(state: &Come2play) -> Option<impl IntoElement> {
    let crews = &state.account.as_ref()?.crews;
    (!crews.is_empty()).then(|| {
        section(Some(tr("come2play.crews"))).children(crews.iter().map(|crew| {
            let code = crew.code.clone();
            let running = crew.squad.is_some();
            row(crew.name.clone())
                .child(small(tr_count(
                    "come2play.crew_people",
                    crew.members.len() as f64,
                    &[],
                )))
                .child(
                    action(
                        format!("squad-crew-{code}"),
                        if running {
                            ButtonTheme::Primary
                        } else {
                            ButtonTheme::Outline
                        },
                        if running {
                            "come2play.crew_join"
                        } else {
                            "come2play.crew_start"
                        },
                    )
                    .on_click(move |_, _, cx| come2play::enter(Entry::Crew(code.clone()), cx)),
                )
        }))
    })
}

fn render_account(state: &Come2play) -> impl IntoElement {
    let section = section(Some(tr("come2play.account")));
    if !state.connected() {
        return section.child(body(tr("come2play.connect_text"))).child(
            div().flex().child(
                action("squad-connect", ButtonTheme::Outline, "come2play.connect")
                    .on_click(|_, _, cx| come2play::connect(cx)),
            ),
        );
    }
    let name = state.account.as_ref().map(|a| a.user.name.clone());
    section.child(
        row(name.map_or_else(SharedString::default, |name| {
            tr_with("come2play.connected_as", &[("name", name.into())])
        }))
        .child(
            action(
                "squad-disconnect",
                ButtonTheme::Outline,
                "come2play.disconnect",
            )
            .on_click(|_, _, cx| come2play::disconnect(cx)),
        ),
    )
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(url)
        .trim_start_matches("www.")
        .to_string()
}

impl Render for SquadPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        for image in come2play::take_stale(cx) {
            let _ = window.drop_image(image);
        }
        let page = div()
            .id("squad-page")
            .size_full()
            .track_focus(&self.focus)
            .text_size(px(theme::BODY_SIZE));
        let Some(entity) = come2play::entity(cx) else {
            // a build without Come2play
            return page;
        };
        let squad = entity.read(cx).squad.clone();
        // the pictures of this frame and of the next card
        let mut urls: Vec<String> = Vec::new();
        if let Some(squad) = &squad {
            if let Some(game) = &squad.game {
                urls.extend(game.image.clone());
            } else if let Some(cards) = &entity.read(cx).cards {
                let left = cards
                    .cards
                    .iter()
                    .filter(|c| !cards.votes.contains_key(&c.slug));
                urls.extend(left.take(3).filter_map(|c| c.image.clone()));
                urls.extend(self.fling.as_ref().and_then(|f| f.card.image.clone()));
            }
        }
        let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
        come2play::show_images("page", &urls, cx);

        let width = self.scroll.viewport_width();
        if width <= 0.0 {
            window.request_animation_frame();
        }
        let content = entity.read(cx);
        let main = match (&squad, content.in_squad()) {
            (Some(squad), _) => self.render_squad(content, squad, width - 64.0, window, cx),
            // in one, before its first answer (a start without the network)
            (None, true) => div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(title(tr("come2play.squad")))
                .when(content.offline, |d| d.child(body(tr("come2play.offline"))))
                .child(
                    div().flex().child(
                        action("squad-leave", ButtonTheme::Outline, "come2play.leave")
                            .on_click(|_, _, cx| come2play::leave(cx)),
                    ),
                )
                .into_any_element(),
            (None, false) => self.render_start(content, cx),
        };
        let waiting = content.waiting.is_some().then(|| {
            section(None).child(
                row(tr("come2play.other_squad"))
                    .child(
                        action("squad-switch", ButtonTheme::Primary, "come2play.switch")
                            .on_click(|_, _, cx| come2play::answer_waiting(true, cx)),
                    )
                    .child(
                        action("squad-stay", ButtonTheme::Outline, "come2play.stay")
                            .on_click(|_, _, cx| come2play::answer_waiting(false, cx)),
                    ),
            )
        });
        let column = div()
            .p(px(32.))
            .flex()
            .flex_col()
            .gap(px(20.))
            .children(waiting)
            .child(main);
        let scrolled = self.scroll.render(now, window, column);
        page.on_key_down(
            cx.listener(|p: &mut Self, ev: &KeyDownEvent, window, cx| p.key(ev, window, cx)),
        )
        // the drag goes on outside the card
        .on_mouse_move(cx.listener(|p: &mut Self, ev: &MouseMoveEvent, _, cx| {
            if let Some((start, dx)) = &mut p.drag {
                if ev.pressed_button != Some(MouseButton::Left) {
                    p.drag = None;
                } else {
                    *dx = f32::from(ev.position.x) - *start;
                }
                cx.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|p: &mut Self, _: &MouseUpEvent, _, cx| {
                match p.drag {
                    Some((_, dx)) if dx.abs() >= THROW => p.vote(dx > 0.0, cx),
                    Some(_) => p.drag = None,
                    None => return,
                }
                cx.notify();
            }),
        )
        .on_scroll_wheel(cx.listener(|p: &mut Self, ev: &ScrollWheelEvent, _, cx| {
            if p.scroll.wheel(ev) {
                cx.notify();
            }
        }))
        .child(scrolled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_under_the_top_one_is_the_next_unseen() {
        let cards: Cards = serde_json::from_value(serde_json::json!({
            "id": "3-x",
            "cards": [{ "slug": "a", "title": "A", "url": "" }, { "slug": "b", "title": "B", "url": "" },
                      { "slug": "c", "title": "C", "url": "" }],
            "votes": { "b": true }
        }))
        .unwrap();
        let top = cards.next().unwrap();
        assert_eq!(top.slug, "a");
        assert_eq!(following(&cards, top).unwrap().slug, "c");
    }

    #[test]
    fn a_mod_page_is_named_by_its_site() {
        assert_eq!(
            host_of("https://www.nexusmods.com/x/mods/1"),
            "nexusmods.com"
        );
    }
}
