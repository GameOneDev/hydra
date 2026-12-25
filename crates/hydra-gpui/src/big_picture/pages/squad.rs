//! Fork: couch mode, a Come2play squad on the television. One controller
//! starts it for everyone on the sofa (they count as people without a device
//! of their own) and swipes for them together; friends join with the code on
//! the screen, from a phone or their own Hydra. Same state as the desktop's
//! `/squad` ([`crate::services::come2play`]), so a squad goes on when Big
//! Picture opens or closes.
//!
//! On a controller: left and right between the buttons, A presses, X is
//! Nope and Y takes the last card back from anywhere on the page.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    ScrollHandle, SharedString, Styled, StyledImage, Window, div, img, prelude::*, px,
};
use hydra_bp_nav::layout as ids;
use hydra_bp_nav::screen_actions::ScreenActionDefinition;
use hydra_core::come2play::{Action, Card, Cards, Phase, Squad};

use super::super::app::BigPicture;
use crate::app::{tr, tr_with};
use crate::big_picture::components::button::{Button, Size, Variant};
use crate::big_picture::components::typography::{Variant as Text, typography};
use crate::big_picture::nav::{self, Handler, elements::Group};
use crate::big_picture::theme;
use crate::services::come2play::{self, Come2play, Entry, Here};

const REGION: &str = ids::SQUAD_PAGE_REGION_ID;
const SCROLL_ID: &str = "page";
const CARD_WIDTH: f32 = 560.0;
const CARD_IMAGE: f32 = CARD_WIDTH * 215.0 / 460.0;

#[derive(Default)]
pub struct SquadPage {
    scroll: ScrollHandle,
    /// The votes given here, for Undo.
    thrown: Vec<String>,
    /// The step's main button; empty while the page isn't open.
    main: &'static str,
    /// The focus goes to it once it is on screen.
    follow: bool,
}

fn on_press(f: impl Fn(&mut App) + 'static) -> Handler {
    Handler::new(move |_, cx| f(cx))
}

fn act(action: Action) -> Handler {
    on_press(move |cx| come2play::act(action.clone(), cx))
}

/// The first card without a vote, now (a press can come after a poll).
fn vote(like: bool) -> Handler {
    on_press(move |cx| {
        let top = come2play::entity(cx)
            .and_then(|s| s.read(cx).cards.as_ref()?.next().map(|c| c.slug.clone()));
        let Some(slug) = top else { return };
        come2play::act(Action::Vote(slug.clone(), Some(like)), cx);
        with_page(cx, |page| page.thrown.push(slug));
    })
}

fn undo() -> Handler {
    on_press(|cx| {
        if let Some(slug) = with_page(cx, |page| page.thrown.pop()).flatten() {
            come2play::act(Action::Vote(slug, None), cx);
        }
    })
}

fn with_page<R>(cx: &mut App, f: impl FnOnce(&mut SquadPage) -> R) -> Option<R> {
    let root = crate::big_picture::root()?;
    Some(root.update(cx, |root, cx| {
        cx.notify();
        f(&mut root.pages.squad)
    }))
}

fn press(id: impl Into<String>, label: SharedString, variant: Variant, handler: Handler) -> Button {
    Button::new(id, label)
        .variant(variant)
        .size(Size::Large)
        .on_click(handler)
}

fn dim(text: impl Into<SharedString>) -> gpui::Div {
    typography(Text::Body, text).text_color(theme::text_secondary())
}

impl SquadPage {
    pub fn unmount(&mut self, cx: &mut App) {
        come2play::show_images("couch", &[], cx);
        self.main = "";
        self.follow = false;
    }

    pub fn render(&mut self, window: &mut Window, cx: &mut Context<BigPicture>) -> AnyElement {
        nav::set_history_top_title("Squad");
        for image in come2play::take_stale(cx) {
            let _ = window.drop_image(image);
        }
        let Some(entity) = come2play::entity(cx) else {
            return div().into_any_element();
        };
        let (squad, cards) = {
            let state = entity.read(cx);
            (state.squad.clone(), state.cards.clone())
        };
        self.load_images(squad.as_deref(), cards.as_ref(), cx);
        let state = entity.read(cx);
        let swiping = squad
            .as_ref()
            .is_some_and(|s| s.phase == Phase::Swiping && s.game.is_none());
        if swiping {
            let mut actions = nav::ScreenActionSet::default();
            actions.press.x = Some(ScreenActionDefinition::Handler(vote(false)));
            actions.press.y = Some(ScreenActionDefinition::Handler(undo()));
            nav::screen_actions("squad-page", actions);
        }
        // the next step has other buttons: the focus goes to its main one,
        // unless it is in the sidebar or the header
        let main = main_button(squad.as_deref());
        let before = std::mem::replace(&mut self.main, main);
        if before != main {
            let inside = nav::current_focus_id().is_none_or(|id| id.starts_with("squad-"));
            self.follow = before.is_empty() || inside;
        }
        if self.follow {
            if nav::item_bounds(main).is_some() {
                self.follow = false;
                nav::set_focus(main, window);
            } else {
                window.request_animation_frame();
            }
        }
        let content = nav::elements::in_scroll(SCROLL_ID, || {
            Group::vertical(REGION).scope(|| {
                let inner = match &squad {
                    None => render_start(state, window),
                    Some(squad) if squad.game.is_some() => render_chosen(state, squad, window),
                    Some(squad) if squad.phase == Phase::Lobby => render_lobby(squad, window),
                    Some(squad) => self.render_cards(state, squad, window),
                };
                div()
                    .relative()
                    .child(nav::elements::region_probe(REGION))
                    .px(px(theme::spacing(16.)))
                    .pt(px(theme::HEADER_HEIGHT + 24.))
                    .pb(px(48.))
                    .child(inner)
                    .into_any_element()
            })
        });
        let scroll = div()
            .id("scroll-area-page")
            .relative()
            .size_full()
            .child(nav::elements::scroll_probe(SCROLL_ID, &self.scroll))
            .child(
                div()
                    .id("scroll-area-box-page")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().min_h_full().bg(theme::background()).child(content)),
            );
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .top(px(-theme::HEADER_HEIGHT))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(scroll),
            )
            .into_any_element()
    }

    fn load_images(&self, squad: Option<&Squad>, cards: Option<&Arc<Cards>>, cx: &mut App) {
        let urls: Vec<&str> = match (squad.and_then(|s| s.game.as_ref()), cards) {
            (Some(game), _) => game.image.as_deref().into_iter().collect(),
            (None, Some(cards)) => cards
                .cards
                .iter()
                .filter(|c| !cards.votes.contains_key(&c.slug))
                .take(3)
                .filter_map(|c| c.image.as_deref())
                .collect(),
            _ => Vec::new(),
        };
        come2play::show_images("couch", &urls, cx);
    }

    fn render_cards(&self, state: &Come2play, squad: &Squad, window: &mut Window) -> AnyElement {
        let Some(cards) = &state.cards else {
            return dim(tr("come2play.loading_cards")).into_any_element();
        };
        let top = cards.next();
        let seen = cards
            .cards
            .iter()
            .filter(|c| cards.votes.contains_key(&c.slug))
            .count();
        let main = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(20.))
            .child(dim(tr_with(
                "come2play.card_n",
                &[
                    ("n", ((seen + 1).min(cards.cards.len()) as i64).into()),
                    ("total", (cards.cards.len() as i64).into()),
                ],
            )))
            .child(match top {
                Some(card) => card_face(card, state).into_any_element(),
                None => typography(Text::H3, tr("come2play.done_title")).into_any_element(),
            })
            .child(Group::horizontal("squad-votes").scope(|| {
                div()
                    .flex()
                    .gap(px(16.))
                    .child(
                        press(
                            "squad-nope",
                            tr("come2play.nope"),
                            Variant::Secondary,
                            vote(false),
                        )
                        .icon("thumbs-down", 20.)
                        .disabled(top.is_none())
                        .render(window),
                    )
                    .child(
                        press(
                            "squad-undo",
                            tr("come2play.undo"),
                            Variant::Secondary,
                            undo(),
                        )
                        .disabled(self.thrown.is_empty())
                        .render(window),
                    )
                    .child(
                        press(
                            "squad-like",
                            tr("come2play.like"),
                            Variant::Primary,
                            vote(true),
                        )
                        .icon("thumbs-up", 20.)
                        .disabled(top.is_none())
                        .render(window),
                    )
                    .into_any_element()
            }));
        div()
            .flex()
            .gap(px(48.))
            .child(div().flex_1().min_w_0().child(main))
            .child(
                div()
                    .w(px(360.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(24.))
                    .child(render_matches(state, squad, window))
                    .child(render_people(squad))
                    .child(leave_button(window)),
            )
            .into_any_element()
    }
}

fn main_button(squad: Option<&Squad>) -> &'static str {
    match squad {
        None => "squad-start",
        Some(Squad {
            game: Some(game), ..
        }) => match come2play::here(game) {
            Here::Ready => "squad-play",
            Here::Unknown => "squad-have",
            _ => "squad-game",
        },
        Some(squad) if squad.phase == Phase::Lobby => {
            if squad.hosting() {
                "squad-swipe"
            } else {
                "squad-leave"
            }
        }
        Some(_) => "squad-like",
    }
}

fn leave_button(window: &mut Window) -> AnyElement {
    press(
        "squad-leave",
        tr("come2play.leave"),
        Variant::Secondary,
        on_press(come2play::leave),
    )
    .render(window)
}

fn render_start(state: &Come2play, window: &mut Window) -> AnyElement {
    let invites = state.account.iter().flat_map(|a| &a.invites);
    let crews = state.account.iter().flat_map(|a| &a.crews);
    div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .max_w(px(720.))
        .child(typography(Text::H1, tr("come2play.couch")))
        .child(dim(tr("come2play.intro")))
        .child(
            div().flex().child(
                press(
                    "squad-start",
                    tr(if state.entering {
                        "come2play.starting"
                    } else {
                        "come2play.couch_start"
                    }),
                    Variant::Primary,
                    on_press(|cx| come2play::enter(Entry::Couch, cx)),
                )
                .disabled(state.entering || state.in_squad())
                .render(window),
            ),
        )
        .children(invites.map(|invite| {
            let code = invite.squad.clone();
            let text = tr_with(
                "come2play.invited_by",
                &[("name", invite.from.name.as_str().into())],
            );
            offer(
                text,
                format!("squad-invite-{}", invite.from.id),
                "come2play.join",
                Entry::Join(code),
                window,
            )
        }))
        .children(crews.map(|crew| {
            let key = if crew.squad.is_some() {
                "come2play.crew_join"
            } else {
                "come2play.crew_start"
            };
            offer(
                crew.name.clone().into(),
                format!("squad-crew-{}", crew.code),
                key,
                Entry::Crew(crew.code.clone()),
                window,
            )
        }))
        .into_any_element()
}

fn offer(
    text: SharedString,
    id: String,
    key: &str,
    entry: Entry,
    window: &mut Window,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .child(div().flex_1().child(typography(Text::H5, text)))
        .child(
            press(
                id,
                tr(key),
                Variant::Secondary,
                on_press(move |cx| come2play::enter(entry.clone(), cx)),
            )
            .render(window),
        )
}

fn render_lobby(squad: &Squad, window: &mut Window) -> AnyElement {
    let hosting = squad.hosting();
    let extra = squad.settings.extra;
    // the address without its scheme, as people type it on a phone
    let address = squad
        .url
        .split("://")
        .nth(1)
        .unwrap_or(&squad.url)
        .to_string();
    div()
        .flex()
        .gap(px(64.))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(dim(tr("come2play.couch_intro")))
                .child(
                    div()
                        .text_size(px(88.))
                        .line_height(px(96.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme::text())
                        .child(squad.code.clone()),
                )
                .child(typography(Text::H4, address))
                .when(hosting, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(typography(Text::H5, tr("come2play.couch_people")))
                            .child(Group::horizontal("squad-people-count").scope(|| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(16.))
                                    .child(
                                        press(
                                            "squad-fewer",
                                            tr("come2play.fewer"),
                                            Variant::Secondary,
                                            act(Action::Extra(extra.saturating_sub(1))),
                                        )
                                        .disabled(extra == 0)
                                        .render(window),
                                    )
                                    // the one with the controller counts too
                                    .child(typography(Text::H3, (extra + 1).to_string()))
                                    .child(
                                        press(
                                            "squad-more",
                                            tr("come2play.more"),
                                            Variant::Secondary,
                                            act(Action::Extra(extra + 1)),
                                        )
                                        .disabled(extra >= 15)
                                        .render(window),
                                    )
                                    .into_any_element()
                            })),
                    )
                })
                .child(Group::horizontal("squad-lobby").scope(|| {
                    div()
                        .flex()
                        .gap(px(16.))
                        .map(|d| {
                            if hosting {
                                d.child(
                                    press(
                                        "squad-swipe",
                                        tr("come2play.couch_ready"),
                                        Variant::Primary,
                                        act(Action::Start),
                                    )
                                    .render(window),
                                )
                            } else {
                                d.child(dim(tr("come2play.wait_host")))
                            }
                        })
                        .child(leave_button(window))
                        .into_any_element()
                })),
        )
        .child(div().w(px(360.)).flex_none().child(render_people(squad)))
        .into_any_element()
}

fn render_people(squad: &Squad) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(typography(Text::H5, tr("come2play.people")))
        .children(squad.members.iter().map(|m| {
            let state = if squad.game.is_some() {
                tr(if m.have {
                    "come2play.has_it"
                } else {
                    "come2play.waiting"
                })
            } else if squad.phase == Phase::Lobby {
                SharedString::default()
            } else {
                tr_with(
                    "come2play.swiped",
                    &[
                        ("done", (m.swiped as i64).into()),
                        ("total", (squad.deck.total as i64).into()),
                    ],
                )
            };
            div()
                .flex()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(typography(Text::Body, m.name.clone())),
                )
                .child(dim(state))
        }))
        .when(squad.settings.extra > 0, |d| {
            d.child(dim(format!(
                "{}: {}",
                tr("come2play.extra"),
                squad.settings.extra
            )))
        })
}

fn card_face(card: &Card, state: &Come2play) -> impl IntoElement + use<> {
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
    let need = (!card.ready).then(|| card.tag.clone());
    div()
        .w(px(CARD_WIDTH))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(picture(card.image.as_deref(), state))
        .child(typography(Text::H2, card.title.clone()))
        .child(dim(facts.join(" · ")))
        .children(need.map(|tag| typography(Text::Body, tag).text_color(theme::alert())))
        .children(card.text.clone().map(|text| {
            // one height for every card, so the buttons stay put
            div().h(px(66.)).overflow_hidden().child(
                typography(Text::Body, text)
                    .w_full()
                    .line_height(px(22.))
                    .line_clamp(3)
                    .text_ellipsis(),
            )
        }))
}

fn picture(url: Option<&str>, state: &Come2play) -> impl IntoElement + use<> {
    div()
        .w(px(CARD_WIDTH))
        .h(px(CARD_IMAGE))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(theme::secondary())
        .children(state.image(url).map(|image| {
            img(image)
                .size_full()
                .rounded(px(8.))
                .object_fit(ObjectFit::Cover)
        }))
}

fn render_matches(
    state: &Come2play,
    squad: &Squad,
    window: &mut Window,
) -> impl IntoElement + use<> {
    let hosting = squad.hosting();
    let title = |slug: &str| {
        let card = state.cards.as_ref().and_then(|cards| cards.card(slug));
        card.map(|card| SharedString::from(card.title.clone()))
    };
    let mut rows: Vec<AnyElement> = Vec::new();
    for slug in &squad.deck.matched {
        let Some(name) = title(slug) else { continue };
        rows.push(if hosting {
            press(
                format!("squad-choose-{slug}"),
                name,
                Variant::Secondary,
                act(Action::Choose(Some(slug.clone()))),
            )
            .full_width()
            .render(window)
        } else {
            typography(Text::Body, name).into_any_element()
        });
    }
    let drawn = squad.draw.as_ref().and_then(|d| {
        Some(tr_with(
            "come2play.drawn",
            &[
                ("by", d.by.as_str().into()),
                ("title", title(&d.slug)?.to_string().into()),
            ],
        ))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(typography(Text::H5, tr("come2play.matches")))
        .when(rows.is_empty(), |d| {
            d.child(dim(tr("come2play.no_matches")))
        })
        .children(rows)
        .children(drawn.map(dim))
        .when(squad.deck.matches > 1, |d| {
            d.child(
                press(
                    "squad-draw",
                    tr("come2play.draw"),
                    Variant::Secondary,
                    act(Action::Draw),
                )
                .full_width()
                .render(window),
            )
        })
        .when(hosting, |d| {
            d.child(
                press(
                    "squad-redeal",
                    tr("come2play.redeal"),
                    Variant::Secondary,
                    act(Action::Redeal),
                )
                .full_width()
                .render(window),
            )
        })
}

fn render_chosen(state: &Come2play, squad: &Squad, window: &mut Window) -> AnyElement {
    let Some(game) = &squad.game else {
        return div().into_any_element();
    };
    let here = come2play::here(game);
    let have = squad.me().is_some_and(|m| m.have);
    let path = come2play::game_path(game);
    div()
        .flex()
        .gap(px(64.))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(dim(tr("come2play.chosen")))
                .child(picture(game.image.as_deref(), state))
                .child(typography(Text::H1, game.title.clone()))
                .children(game.catch.as_ref().map(|c| dim(c.text.clone())))
                .child(Group::horizontal("squad-chosen").scope(|| {
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(16.))
                        .when(here == Here::Ready, |d| {
                            d.child(
                                press(
                                    "squad-play",
                                    tr("come2play.play"),
                                    Variant::Primary,
                                    on_press(come2play::play),
                                )
                                .icon("play", 20.)
                                .render(window),
                            )
                        })
                        .children(path.map(|path| {
                            press(
                                "squad-game",
                                tr("come2play.open_in_hydra"),
                                if here == Here::Ready {
                                    Variant::Secondary
                                } else {
                                    Variant::Primary
                                },
                                on_press(move |cx| {
                                    crate::big_picture::navigate(&path, cx);
                                }),
                            )
                            .render(window)
                        }))
                        .child({
                            let button = press(
                                "squad-have",
                                tr("come2play.have_it"),
                                Variant::Secondary,
                                act(Action::Have(!have)),
                            );
                            if have {
                                button.icon("check", 20.)
                            } else {
                                button
                            }
                            .render(window)
                        })
                        .when(squad.hosting(), |d| {
                            d.child(
                                press(
                                    "squad-back",
                                    tr("come2play.back_to_cards"),
                                    Variant::Secondary,
                                    act(Action::Choose(None)),
                                )
                                .render(window),
                            )
                        })
                        .into_any_element()
                }))
                .when(here == Here::Unknown, |d| {
                    d.child(dim(tr("come2play.not_on_hydra")))
                }),
        )
        .child(
            div()
                .w(px(360.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(render_people(squad))
                .child(leave_button(window)),
        )
        .into_any_element()
}
