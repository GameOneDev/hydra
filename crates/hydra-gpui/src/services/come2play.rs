//! Fork: Come2play squads in Hydra. One squad at a time, kept over a
//! restart; every surface (the title bar's pill and panel, the squad page,
//! Big Picture's couch mode) draws the state here and changes it through
//! [`act`], so they always agree.
//!
//! The site is only asked while there is a reason to: a squad the person is
//! in ([`come2play::poll_delay`]), or a connected account while a Hydra
//! window is in front. A build without the site's address
//! (`MAIN_VITE_COME2PLAY_API_URL`) has none of this ([`enabled`]).
//!
//! What leaves this computer: a name and votes, by the person's own hand;
//! that they have the chosen game, once they said it may ([`share_library`]);
//! that a crew played it, when they press Play. Never the library, nor the
//! Hydra account.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{App, AppContext, Entity, Global, RenderImage, SharedString};
use hydra_core::come2play::{
    self, Account, Action, Cards, ChatLine, Client, Error, Event, Game, Phase, Poll, Seat, Squad,
};
use serde::{Deserialize, Serialize};

use crate::app::{self, tr, tr_with, tr_with_string};
use crate::components::toast;
use crate::ui_thread;

/// The seat, sealed: whoever has it is this person in the squad.
const SEAT_KEY: &str = "come2playSquad";
/// The connected accounts' tokens, one for each Hydra account.
const ACCOUNT_KEY: &str = "come2playAccount";
/// "yes" / "no": may Hydra tell the squad that this computer has the game.
const SHARE_KEY: &str = "come2playShareLibrary";
/// How often invitations and crews are looked up while Hydra is in front.
const ACCOUNT_EVERY: Duration = Duration::from_secs(150);
/// As many lines as the chat panel shows.
const CHAT_KEPT: usize = 60;

#[derive(Clone, Serialize, Deserialize)]
struct SavedSeat {
    base: String,
    code: String,
    seat: Seat,
}

/// A stored secret: what [`hydra_safe_storage::seal`] made.
#[derive(Serialize, Deserialize)]
struct Sealed {
    value: String,
    encrypted: bool,
}

#[derive(Default)]
pub struct Come2play {
    seat: Option<(String, Seat)>,
    pub squad: Option<Arc<Squad>>,
    pub cards: Option<Arc<Cards>>,
    /// The deck asked for, so one change asks once.
    cards_asked: String,
    pub chat: Vec<ChatLine>,
    /// Starting, joining or taking over a seat.
    pub entering: bool,
    /// The site didn't answer the last time.
    pub offline: bool,
    failures: u32,
    /// Bumped when the seat changes: an answer for an older one is dropped.
    generation: u64,
    /// Bumped by every planned poll: only the last one runs.
    poll: u64,
    /// A poll is on its way.
    polling: bool,
    /// Sent one after another, so a vote and its undo can't cross.
    queue: VecDeque<Action>,
    sending: bool,
    /// The chosen game ("code slug") Hydra already spoke up about: a person
    /// who takes "I have it" back isn't overruled.
    told: Option<String>,
    // the account
    token: Option<String>,
    /// Whose token it is: the Hydra account's id, or "" signed out.
    owner: Option<String>,
    pub account: Option<Arc<Account>>,
    /// The secret of the connection being made in the browser.
    verifier: Option<String>,
    account_timer: u64,
    /// Invitations already shown.
    seen_invites: HashSet<(String, String)>,
    /// A link into another squad, waiting for the person's yes.
    pub waiting: Option<Entry>,
    images: HashMap<String, Option<Arc<RenderImage>>>,
    shown: HashMap<&'static str, HashSet<String>>,
    stale: Vec<Arc<RenderImage>>,
}

/// A way into a squad.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Create,
    Join(String),
    Redeem(String, String),
    /// A crew's own squad, opened when none runs.
    Crew(String),
    /// A new one for the people in this room (couch mode).
    Couch,
}

impl Come2play {
    pub fn in_squad(&self) -> bool {
        self.seat.is_some()
    }
    pub fn connected(&self) -> bool {
        self.token.is_some()
    }
    /// The code of the squad the person sits in, also before its first
    /// answer.
    pub fn code(&self) -> Option<&str> {
        self.seat.as_ref().map(|(code, _)| code.as_str())
    }
    /// The picture at `url` when it is loaded ([`show_images`] asks for it).
    pub fn image(&self, url: Option<&str>) -> Option<Arc<RenderImage>> {
        self.images.get(url?).cloned().flatten()
    }
    /// The crew whose squad this is.
    fn crew(&self) -> Option<&str> {
        let code = self.code()?;
        let crews = &self.account.as_ref()?.crews;
        crews
            .iter()
            .find(|c| c.squad.as_deref() == Some(code))
            .map(|c| c.code.as_str())
    }
}

struct Come2playGlobal(Entity<Come2play>);

impl Global for Come2playGlobal {}

pub fn entity(cx: &App) -> Option<Entity<Come2play>> {
    cx.try_global::<Come2playGlobal>().map(|g| g.0.clone())
}

/// The site's client; None in a build without its address. A test run only
/// talks to a site on this computer: a real squad has other people in it.
fn client() -> Option<Client> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let base = hydra_core::config::come2play_api_url();
            let local = base.starts_with("http://");
            if !local && hydra_core::test_mode::account_writes_blocked() {
                return None;
            }
            Client::new(&base)
        })
        .clone()
}

pub fn enabled() -> bool {
    client().is_some()
}

pub fn install(cx: &mut App) {
    if !enabled() {
        return;
    }
    let state = cx.new(|_| Come2play::default());
    cx.set_global(Come2playGlobal(state.clone()));
    if let Some(saved) = load_seat() {
        state.update(cx, |s, _| s.seat = Some((saved.code, saved.seat)));
        plan_poll(Duration::ZERO, cx);
    }
}

/// The Hydra account changed or is known now: its own connection follows.
/// Called with every applied session.
pub fn on_session(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let owner = app::session(cx).read(cx).user_id.to_string();
    if state.read(cx).owner.as_deref() == Some(&owner) {
        return;
    }
    let token = tokens().remove(&owner).and_then(unseal);
    let connected = token.is_some();
    state.update(cx, |s, cx| {
        s.owner = Some(owner);
        s.token = token;
        s.account = None;
        s.verifier = None;
        s.seen_invites.clear();
        cx.notify();
    });
    if connected {
        refresh_account(cx);
    }
}

// ---- what is kept --------------------------------------------------------

fn seal(plain: &str) -> Option<Sealed> {
    hydra_safe_storage::seal(plain)
        .inspect_err(|e| log::warn!(target: "come2play", "couldn't seal: {e}"))
        .ok()
        .map(|(value, encrypted)| Sealed { value, encrypted })
}

fn unseal(sealed: Sealed) -> Option<String> {
    hydra_safe_storage::open(&sealed.value, sealed.encrypted)
}

fn load_seat() -> Option<SavedSeat> {
    let sealed: Sealed = serde_json::from_str(&app::storage_get(SEAT_KEY)?).ok()?;
    let saved: SavedSeat = serde_json::from_str(&unseal(sealed)?).ok()?;
    // a seat in another site's squad is of no use here
    (saved.base == hydra_core::config::come2play_api_url()).then_some(saved)
}

fn save_seat(code: &str, seat: &Seat) {
    let saved = SavedSeat {
        base: hydra_core::config::come2play_api_url(),
        code: code.to_string(),
        seat: seat.clone(),
    };
    let sealed = serde_json::to_string(&saved).ok().and_then(|s| seal(&s));
    if let Some(text) = sealed.and_then(|s| serde_json::to_string(&s).ok()) {
        app::storage_set(SEAT_KEY, &text);
    }
}

fn tokens() -> HashMap<String, Sealed> {
    app::storage_get(ACCOUNT_KEY)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_token(owner: &str, token: Option<&str>) {
    let mut all = tokens();
    match token.and_then(seal) {
        Some(sealed) => all.insert(owner.to_string(), sealed),
        None => all.remove(owner),
    };
    if let Ok(text) = serde_json::to_string(&all) {
        app::storage_set(ACCOUNT_KEY, &text);
    }
}

/// None until the person was asked.
pub fn share_library() -> Option<bool> {
    app::storage_get(SHARE_KEY).map(|v| v == "yes")
}

pub fn set_share_library(share: bool, cx: &mut App) {
    app::storage_set(SHARE_KEY, if share { "yes" } else { "no" });
    speak_up(cx);
    if let Some(state) = entity(cx) {
        state.update(cx, |_, cx| cx.notify());
    }
}

// ---- into a squad and out ------------------------------------------------

/// Opens the squad page and enters, asking first when the person already is
/// in another squad.
pub fn enter(entry: Entry, cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let here = state.read(cx).code().map(str::to_string);
    match (&entry, here) {
        (Entry::Join(code) | Entry::Redeem(code, _), Some(here)) if *code == here => return,
        (_, Some(_)) => {
            state.update(cx, |s, cx| {
                s.waiting = Some(entry);
                cx.notify();
            });
            return;
        }
        _ => {}
    }
    go_in(entry, cx);
}

/// The answer to [`Come2play::waiting`].
pub fn answer_waiting(switch: bool, cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let entry = state.update(cx, |s, cx| {
        cx.notify();
        s.waiting.take()
    });
    if let (true, Some(entry)) = (switch, entry) {
        leave(cx);
        go_in(entry, cx);
    }
}

fn go_in(entry: Entry, cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    if state.read(cx).entering {
        return;
    }
    let token = state.read(cx).token.clone();
    let name = {
        let session = app::session(cx).read(cx);
        session.signed_in.then(|| session.display_name.to_string())
    };
    let couch = entry == Entry::Couch;
    let generation = state.update(cx, |s, cx| {
        s.entering = true;
        s.waiting = None;
        cx.notify();
        s.generation
    });
    ui_thread::spawn(
        "come2play-enter",
        move || {
            let (token, name) = (token.as_deref(), name.as_deref());
            match &entry {
                Entry::Create | Entry::Couch => client.create(token, name),
                Entry::Join(code) => client.join(code, token, name),
                Entry::Redeem(code, ticket) => client.redeem(code, ticket),
                Entry::Crew(crew) => {
                    let token = token.ok_or(Error::NotConnected)?;
                    client.join(&client.crew_squad(token, crew)?, Some(token), name)
                }
            }
        },
        move |answer, cx| {
            let Some(state) = entity(cx) else { return };
            let current = state.update(cx, |s, cx| {
                s.entering = false;
                cx.notify();
                s.generation == generation
            });
            match answer {
                Ok((seat, squad)) if current => {
                    save_seat(&squad.code, &seat);
                    state.update(cx, |s, _| {
                        s.generation += 1;
                        s.seat = Some((squad.code.clone(), seat));
                        s.told = None;
                    });
                    apply(squad, cx);
                    if couch {
                        act(Action::Place("room"), cx);
                    }
                    // a crew's new squad shows its crew from now on
                    refresh_account(cx);
                }
                // the person left while it was on its way: no ghost stays there
                Ok((seat, squad)) => say_goodbye(squad.code, seat),
                Err(error) => complain(&error, cx),
            }
        },
    );
}

pub fn leave(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let seat = state.read(cx).seat.clone();
    forget_squad(cx);
    if let Some((code, seat)) = seat {
        say_goodbye(code, seat);
    }
}

fn say_goodbye(code: String, seat: Seat) {
    let Some(client) = client() else { return };
    ui_thread::spawn(
        "come2play-leave",
        move || client.leave(&code, &seat),
        |answer, _| {
            if let Err(error) = answer {
                log::warn!(target: "come2play", "leaving: {error:?}");
            }
        },
    );
}

fn forget_squad(cx: &mut App) {
    app::storage_remove(SEAT_KEY);
    let Some(state) = entity(cx) else { return };
    state.update(cx, |s, cx| {
        s.generation += 1;
        s.poll += 1;
        s.seat = None;
        s.squad = None;
        s.cards = None;
        s.cards_asked.clear();
        s.chat.clear();
        s.queue.clear();
        s.sending = false;
        s.polling = false;
        s.failures = 0;
        s.offline = false;
        cx.notify();
    });
}

// ---- following it --------------------------------------------------------

fn in_front(cx: &App) -> bool {
    // Big Picture is its own window; a game over it isn't "in front"
    cx.active_window().is_some()
}

fn plan_poll(after: Duration, cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let ticket = state.update(cx, |s, _| {
        s.poll += 1;
        s.poll
    });
    cx.spawn(async move |cx| {
        cx.background_executor().timer(after).await;
        cx.update(|cx| {
            if entity(cx).is_some_and(|s| s.read(cx).poll == ticket) {
                poll_now(cx);
            }
        });
    })
    .detach();
}

/// Asks at once (a surface opened, a window came to the front).
pub fn refresh(cx: &mut App) {
    if entity(cx).is_some_and(|s| s.read(cx).in_squad()) {
        plan_poll(Duration::ZERO, cx);
    }
}

fn poll_now(cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    let s = state.read(cx);
    let Some((code, seat)) = s.seat.clone().filter(|_| !s.polling) else {
        return;
    };
    let version = s.squad.as_ref().map(|q| q.version);
    let (generation, chat) = (s.generation, last_line(s));
    state.update(cx, |s, _| s.polling = true);
    ui_thread::spawn(
        "come2play-poll",
        move || client.poll(&code, &seat, version, chat),
        move |answer, cx| {
            let Some(state) = entity(cx) else { return };
            if state.read(cx).generation != generation {
                return;
            }
            state.update(cx, |s, _| s.polling = false);
            match answer {
                Ok(poll) => {
                    state.update(cx, |s, cx| {
                        s.failures = 0;
                        if std::mem::take(&mut s.offline) {
                            cx.notify();
                        }
                    });
                    if let Poll::Changed(squad) = poll {
                        apply(*squad, cx);
                    } else {
                        speak_up(cx);
                        plan_next(cx);
                    }
                }
                Err(error) => failed(error, cx),
            }
        },
    );
}

fn plan_next(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    plan_poll(
        come2play::poll_delay(in_front(cx), state.read(cx).failures),
        cx,
    );
}

fn last_line(s: &Come2play) -> u64 {
    s.chat.last().map_or(0, |line| line.n)
}

fn failed(error: Error, cx: &mut App) {
    match error {
        // the site forgets a squad after a day: nothing went wrong
        Error::Ended | Error::NotInSquad => {
            let text = match error {
                Error::Ended => "come2play.ended",
                _ => "come2play.removed",
            };
            forget_squad(cx);
            toast::warning(tr(text), cx);
        }
        error => {
            log::warn!(target: "come2play", "{error:?}");
            if let Some(state) = entity(cx) {
                state.update(cx, |s, cx| {
                    s.failures = s.failures.saturating_add(1);
                    // one lost answer is not worth a word
                    s.offline = s.failures > 1;
                    cx.notify();
                });
            }
            plan_next(cx);
        }
    }
}

/// Takes in the squad as the site has it now.
fn apply(squad: Squad, cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let old = state.read(cx).squad.clone();
    // two answers can cross: the newer one stays
    let older = old
        .as_ref()
        .is_some_and(|o| o.code == squad.code && o.version > squad.version);
    let mut lines = squad.chat.clone();
    let squad = Arc::new(squad);
    state.update(cx, |s, cx| {
        let last = last_line(s);
        lines.retain(|line| line.n > last);
        s.chat.append(&mut lines);
        let extra = s.chat.len().saturating_sub(CHAT_KEPT);
        s.chat.drain(..extra);
        if !older {
            s.squad = Some(squad.clone());
        }
        cx.notify();
    });
    if !older {
        if let Some(old) = old.filter(|o| o.code == squad.code) {
            for event in come2play::events(&old, &squad) {
                announce(event, cx);
            }
        }
        fetch_cards(&squad, cx);
        speak_up(cx);
    }
    plan_next(cx);
}

fn fetch_cards(squad: &Squad, cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    // the lobby's cards still change with everybody who comes in
    if squad.phase == Phase::Lobby || state.read(cx).cards_asked == squad.deck.id {
        return;
    }
    let Some((code, seat)) = state.read(cx).seat.clone() else {
        return;
    };
    let id = squad.deck.id.clone();
    let generation = state.update(cx, |s, _| {
        s.cards_asked = id.clone();
        s.generation
    });
    ui_thread::spawn(
        "come2play-cards",
        move || client.cards(&code, &seat),
        move |answer, cx| {
            let Some(state) = entity(cx) else { return };
            if state.read(cx).generation != generation || state.read(cx).cards_asked != id {
                return;
            }
            state.update(cx, |s, cx| {
                match answer {
                    Ok(mut cards) => {
                        // votes still on their way
                        for action in &s.queue {
                            if let Action::Vote(slug, like) = action {
                                note_vote(&mut cards, slug, *like);
                            }
                        }
                        s.cards = Some(Arc::new(cards));
                    }
                    Err(error) => {
                        log::warn!(target: "come2play", "cards: {error:?}");
                        // the next change of the squad, or poll, asks again
                        s.cards_asked.clear();
                        if let Some(squad) = &s.squad {
                            let mut stale = (**squad).clone();
                            stale.version = 0;
                            s.squad = Some(Arc::new(stale));
                        }
                    }
                }
                cx.notify();
            });
        },
    );
}

fn note_vote(cards: &mut Cards, slug: &str, like: Option<bool>) {
    match like {
        Some(like) => cards.votes.insert(slug.to_string(), like),
        None => cards.votes.remove(slug),
    };
}

// ---- doing things --------------------------------------------------------

/// Does `action`. A vote shows at once; everything else when the site says so.
pub fn act(action: Action, cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    if !state.read(cx).in_squad() {
        return;
    }
    state.update(cx, |s, cx| {
        if let (Action::Vote(slug, like), Some(cards)) = (&action, &mut s.cards) {
            note_vote(Arc::make_mut(cards), slug, *like);
        }
        s.queue.push_back(action);
        cx.notify();
    });
    send_next(cx);
}

fn send_next(cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    let s = state.read(cx);
    if s.sending {
        return;
    }
    let (Some(action), Some((code, seat))) = (s.queue.front().cloned(), s.seat.clone()) else {
        return;
    };
    let (generation, chat) = (s.generation, last_line(s));
    state.update(cx, |s, _| s.sending = true);
    ui_thread::spawn(
        "come2play-act",
        move || {
            let answer = client.act(&code, &seat, &action, chat);
            // one more try over a dropped connection: every action but a
            // chat line and a draw is the same done twice
            match (&answer, &action) {
                (_, Action::Say(_) | Action::Draw | Action::Redeal) => answer,
                (Err(Error::Unreachable), _) => client.act(&code, &seat, &action, chat),
                _ => answer,
            }
        },
        move |answer, cx| {
            let Some(state) = entity(cx) else { return };
            if state.read(cx).generation != generation {
                return;
            }
            let sent = state.update(cx, |s, _| {
                s.sending = false;
                s.queue.pop_front()
            });
            match answer {
                Ok(squad) => apply(squad, cx),
                Err(error @ (Error::Ended | Error::NotInSquad)) => failed(error, cx),
                Err(error) => {
                    // a vote that didn't arrive goes back to its card
                    if let Some(Action::Vote(slug, _)) = &sent {
                        state.update(cx, |s, cx| {
                            if let Some(cards) = &mut s.cards {
                                note_vote(Arc::make_mut(cards), slug, None);
                            }
                            cx.notify();
                        });
                    }
                    complain(&error, cx);
                }
            }
            send_next(cx);
        },
    );
}

fn complain(error: &Error, cx: &mut App) {
    match error {
        Error::Refused(words) => toast::error(words.clone(), cx),
        Error::Ended => toast::warning(tr("come2play.ended"), cx),
        Error::NotInSquad => toast::warning(tr("come2play.removed"), cx),
        Error::NotConnected => {
            forget_account(cx);
            toast::warning(tr("come2play.connect_again"), cx);
        }
        Error::Unreachable => toast::error(tr("come2play.unreachable"), cx),
    }
}

/// Hands the seat to a browser: the same person there, not a second one.
pub fn open_in_browser(cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    let s = state.read(cx);
    let (Some((code, seat)), Some(url)) = (s.seat.clone(), s.squad.as_ref().map(|q| q.url.clone()))
    else {
        return;
    };
    ui_thread::spawn(
        "come2play-ticket",
        move || client.ticket(&code, &seat),
        move |ticket, cx| match ticket {
            // after the #: it reaches neither the site's logs nor a referrer
            Ok(ticket) => super::checkout::open_external(&format!("{url}#ticket={ticket}")),
            Err(error) => complain(&error, cx),
        },
    );
}

// ---- the chosen game -----------------------------------------------------

/// How the chosen game stands on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    /// It can be launched.
    Ready,
    /// In the library, not installed.
    Listed,
    Missing,
    /// No Steam page, so Hydra has none either.
    Unknown,
}

pub fn here(game: &Game) -> Here {
    let Some(id) = game.steam_app_id else {
        return Here::Unknown;
    };
    match app::find_library_game("steam", &id.to_string()) {
        Some(found) if found.members.iter().any(|m| m.is_playable()) => Here::Ready,
        Some(_) => Here::Listed,
        None => Here::Missing,
    }
}

/// Tells the squad "I have it", once for a chosen game, when the person let
/// Hydra do so. Tried with every answer: a game can finish installing while
/// the squad waits.
fn speak_up(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let Some(squad) = state.read(cx).squad.clone() else {
        return;
    };
    let Some(game) = &squad.game else { return };
    if share_library() != Some(true) || here(game) != Here::Ready {
        return;
    }
    let what = format!("{} {}", squad.code, game.slug);
    if state.read(cx).told.as_deref() == Some(&what) {
        return;
    }
    state.update(cx, |s, _| s.told = Some(what));
    if squad.me().is_some_and(|me| !me.have) {
        act(Action::Have(true), cx);
    }
}

/// Launches the chosen game, and writes it down for the crew whose squad
/// this is.
pub fn play(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let Some(game) = state.read(cx).squad.as_ref().and_then(|q| q.game.clone()) else {
        return;
    };
    let Some(id) = game.steam_app_id.filter(|_| here(&game) == Here::Ready) else {
        return;
    };
    let id = id.to_string();
    let member = app::find_library_game("steam", &id)
        .and_then(|found| found.members.iter().find(|m| m.is_playable()).cloned());
    match member {
        Some(member) => super::games::play(member.shop(), member.object_id(), cx),
        None => return,
    }
    let s = state.read(cx);
    if let (Some(token), Some(crew), Some(client)) =
        (s.token.clone(), s.crew().map(str::to_string), client())
    {
        ui_thread::spawn(
            "come2play-played",
            move || client.crew_played(&token, &crew, &game.slug),
            |answer, _| {
                if let Err(error) = answer {
                    log::warn!(target: "come2play", "played: {error:?}");
                }
            },
        );
    }
}

/// The chosen game's page in Hydra.
pub fn game_path(game: &Game) -> Option<String> {
    game.steam_app_id
        .map(|id| format!("/game/steam/{id}?title={}", crate::nav::encode(&game.title)))
}

/// Opens a link the site gave: a shop's or a mod's page, or a mod manager's
/// own link. Nothing else, so a wrong answer can't start a program.
pub fn open_link(url: &str) {
    const SCHEMES: [&str; 3] = ["https://", "ror2mm://", "steam://url/"];
    if SCHEMES.iter().any(|scheme| url.starts_with(scheme)) {
        super::checkout::open_external(url);
    } else {
        log::warn!(target: "come2play", "not opening a link of another kind");
    }
}

// ---- telling the person --------------------------------------------------

fn announce(event: Event, cx: &mut App) {
    let text = match &event {
        Event::Joined(name) => tr_with("come2play.event_joined", &[("name", name.as_str().into())]),
        Event::SwipingStarted => tr("come2play.event_swiping"),
        Event::GameChosen(title) => tr_with(
            "come2play.event_chosen",
            &[("title", title.as_str().into())],
        ),
        Event::EveryoneReady(title) => {
            tr_with("come2play.event_ready", &[("title", title.as_str().into())])
        }
    };
    // somebody coming in shows in the title bar; the rest is worth a word
    if matches!(event, Event::Joined(_)) && in_front(cx) {
        return;
    }
    tell(text, "/squad".into(), cx);
}

/// A toast in front of the person, a system notification behind a game.
fn tell(text: SharedString, path: String, cx: &mut App) {
    if in_front(cx) {
        toast::success(text, cx);
        return;
    }
    super::notify::show_clickable_async(
        tr_with_string("come2play.squad", &[]),
        text.to_string(),
        None,
        move || {
            let path = path.clone();
            ui_thread::invoke(move |cx| {
                super::deeplink::show_main_window(cx);
                crate::shell::navigate(path, cx);
            });
        },
    );
}

// ---- the account ---------------------------------------------------------

/// Opens the site's page where the person connects their account.
pub fn connect(cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    let verifier = come2play::verifier();
    super::checkout::open_external(&client.connect_page(&verifier));
    state.update(cx, |s, _| s.verifier = Some(verifier));
}

/// The page's answer (`hydralauncher://come2play?code=`).
pub fn on_connect_code(code: &str, cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    // only an answer to a question this Hydra asked: anybody can write a link
    let verifier = state.update(cx, |s, _| s.verifier.take());
    let Some(verifier) = verifier.filter(|_| come2play::is_code(code)) else {
        toast::warning(tr("come2play.connect_again"), cx);
        return;
    };
    let code = code.to_string();
    let owner = state.read(cx).owner.clone().unwrap_or_default();
    ui_thread::spawn(
        "come2play-token",
        move || client.token(&code, &verifier),
        move |answer, cx| {
            let Some(state) = entity(cx) else { return };
            match answer {
                Ok((token, person)) => {
                    save_token(&owner, Some(&token));
                    // another Hydra account signed in meanwhile
                    if state.read(cx).owner.clone().unwrap_or_default() != owner {
                        return;
                    }
                    state.update(cx, |s, cx| {
                        s.token = Some(token);
                        cx.notify();
                    });
                    toast::success(
                        tr_with(
                            "come2play.connected_as",
                            &[("name", person.name.as_str().into())],
                        ),
                        cx,
                    );
                    refresh_account(cx);
                }
                Err(error) => complain(&error, cx),
            }
        },
    );
}

pub fn disconnect(cx: &mut App) {
    let token = entity(cx).and_then(|s| s.read(cx).token.clone());
    forget_account(cx);
    if let (Some(token), Some(client)) = (token, client()) {
        ui_thread::spawn(
            "come2play-disconnect",
            move || client.disconnect(&token),
            |answer, _| {
                if let Err(error) = answer {
                    log::warn!(target: "come2play", "disconnecting: {error:?}");
                }
            },
        );
    }
}

fn forget_account(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let owner = state.update(cx, |s, cx| {
        s.token = None;
        s.account = None;
        s.account_timer += 1;
        cx.notify();
        s.owner.clone().unwrap_or_default()
    });
    save_token(&owner, None);
}

fn plan_account(cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let ticket = state.update(cx, |s, _| {
        s.account_timer += 1;
        s.account_timer
    });
    cx.spawn(async move |cx| {
        cx.background_executor().timer(ACCOUNT_EVERY).await;
        cx.update(|cx| {
            if entity(cx).is_none_or(|s| s.read(cx).account_timer != ticket) {
                return;
            }
            if in_front(cx) {
                refresh_account(cx);
            } else {
                plan_account(cx);
            }
        });
    })
    .detach();
}

/// Friends, invitations and crews, now.
pub fn refresh_account(cx: &mut App) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    let Some(token) = state.read(cx).token.clone() else {
        return;
    };
    plan_account(cx);
    let asked = token.clone();
    ui_thread::spawn(
        "come2play-account",
        move || client.account(&token),
        move |answer, cx| {
            let Some(state) = entity(cx) else { return };
            if state.read(cx).token.as_deref() != Some(&asked) {
                return;
            }
            match answer {
                Ok(account) => {
                    let fresh = state.update(cx, |s, cx| {
                        let here = s.code().map(str::to_string);
                        let fresh: Vec<_> = account
                            .invites
                            .iter()
                            .filter(|i| here.as_deref() != Some(&i.squad))
                            .filter(|i| s.seen_invites.insert((i.from.id.clone(), i.squad.clone())))
                            .cloned()
                            .collect();
                        s.account = Some(Arc::new(account));
                        cx.notify();
                        fresh
                    });
                    for invite in fresh {
                        let text = tr_with(
                            "come2play.invited_by",
                            &[("name", invite.from.name.as_str().into())],
                        );
                        tell(text, "/squad".into(), cx);
                    }
                }
                Err(error @ Error::NotConnected) => complain(&error, cx),
                Err(error) => log::warn!(target: "come2play", "account: {error:?}"),
            }
        },
    );
}

/// Something done as the account, then the account again.
fn as_account(
    work: impl FnOnce(&Client, &str) -> Result<(), Error> + Send + 'static,
    done: Option<SharedString>,
    cx: &mut App,
) {
    let (Some(state), Some(client)) = (entity(cx), client()) else {
        return;
    };
    let Some(token) = state.read(cx).token.clone() else {
        return;
    };
    ui_thread::spawn(
        "come2play-as-account",
        move || work(&client, &token),
        move |answer, cx| match answer {
            Ok(()) => {
                if let Some(text) = done {
                    toast::success(text, cx);
                }
                refresh_account(cx);
            }
            Err(error) => complain(&error, cx),
        },
    );
}

pub fn invite(friend: String, name: &str, cx: &mut App) {
    let Some(code) = entity(cx).and_then(|s| s.read(cx).code().map(str::to_string)) else {
        return;
    };
    let said = tr_with("come2play.invite_sent", &[("name", name.into())]);
    as_account(
        move |client, token| client.invite(token, &friend, &code),
        Some(said),
        cx,
    );
}

pub fn dismiss_invite(friend: String, cx: &mut App) {
    if let Some(state) = entity(cx) {
        state.update(cx, |s, cx| {
            if let Some(account) = &mut s.account {
                Arc::make_mut(account)
                    .invites
                    .retain(|i| i.from.id != friend);
            }
            cx.notify();
        });
    }
    as_account(
        move |client, token| client.dismiss_invite(token, &friend),
        None,
        cx,
    );
}

// ---- links and pictures --------------------------------------------------

/// `hydralauncher://squad?code=…&ticket=…`. A ticket was made by the person's
/// own browser a moment ago, so it is used at once. A link without one could
/// come from anybody: it only fills in the code, and the person presses Join,
/// because joining shows their name.
pub fn on_squad_link(code: Option<&str>, ticket: Option<&str>, cx: &mut App) {
    if !enabled() {
        return;
    }
    let Some(code) = code.and_then(come2play::parse_code) else {
        crate::shell::navigate("/squad", cx);
        return;
    };
    match ticket.filter(|t| come2play::is_ticket(t)) {
        Some(ticket) => {
            crate::shell::navigate("/squad", cx);
            enter(Entry::Redeem(code, ticket.to_string()), cx);
        }
        None => crate::shell::navigate(format!("/squad?code={code}"), cx),
    }
}

/// The pictures `surface` draws now: missing ones are loaded, and those no
/// surface draws any more are let go ([`take_stale`]).
pub fn show_images(surface: &'static str, urls: &[&str], cx: &mut App) {
    let Some(state) = entity(cx) else { return };
    let wanted: HashSet<String> = urls
        .iter()
        .filter(|url| url.starts_with("https://"))
        .map(|url| url.to_string())
        .collect();
    if state.read(cx).shown.get(surface) == Some(&wanted) {
        return;
    }
    let missing = state.update(cx, |s, _| {
        s.shown.insert(surface, wanted);
        let shown: HashSet<&String> = s.shown.values().flatten().collect();
        let missing: Vec<String> = shown
            .iter()
            .filter(|url| !s.images.contains_key(**url))
            .map(|url| url.to_string())
            .collect();
        let gone: Vec<String> = s
            .images
            .keys()
            .filter(|url| !shown.contains(url))
            .cloned()
            .collect();
        for url in gone {
            s.stale.extend(s.images.remove(&url).flatten());
        }
        for url in &missing {
            s.images.insert(url.clone(), None);
        }
        missing
    });
    let width = (720.0 * app::scale()).ceil() as u32;
    for url in missing {
        crate::images::load_max_width(url.clone(), width, move |image, cx| {
            if let Some(state) = entity(cx) {
                state.update(cx, |s, cx| {
                    // nothing draws it any more
                    if let Some(slot) = s.images.get_mut(&url) {
                        *slot = Some(image);
                        cx.notify();
                    }
                });
            }
        });
    }
}

/// Pictures to drop from the window's GPU atlas.
pub fn take_stale(cx: &mut App) -> Vec<Arc<RenderImage>> {
    entity(cx).map_or_else(Vec::new, |s| {
        s.update(cx, |s, _| std::mem::take(&mut s.stale))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vote_shows_before_the_site_has_it() {
        let mut cards = Cards::default();
        note_vote(&mut cards, "valheim", Some(true));
        assert_eq!(cards.votes.get("valheim"), Some(&true));
        note_vote(&mut cards, "valheim", None);
        assert!(cards.votes.is_empty());
    }

    #[test]
    fn a_kept_secret_comes_back() {
        hydra_safe_storage::use_test_keys();
        let sealed = seal("secret").unwrap();
        let text = serde_json::to_string(&sealed).unwrap();
        assert_eq!(
            unseal(serde_json::from_str(&text).unwrap()).as_deref(),
            Some("secret")
        );
    }
}
