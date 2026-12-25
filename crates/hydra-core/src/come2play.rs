//! Fork: squads on Come2play (the site that finds games a whole group can
//! play): the client of its `/api/v1/squads`.
//!
//! The site's address is fixed at build time (`MAIN_VITE_COME2PLAY_API_URL`,
//! a GitHub Actions secret in the release builds); without it [`Client::new`]
//! gives nothing and the feature isn't there.
//!
//! - A person's place in a squad is a [`Seat`]: whoever holds its secret is
//!   that person. It is only ever sent to the site itself, in a header.
//! - Between a browser and Hydra the seat is handed over with a ticket that
//!   works once ([`Client::ticket`], [`Client::redeem`]), so a person who
//!   uses both is one member of the squad.
//! - A connected account ([`connect_url`], [`Client::token`]) adds the
//!   person's friends, invitations and crews ([`Client::account`]). Its token
//!   opens `/api/v1` only, and the site's profile page can cut it off.
//! - Nothing here knows about the person's library: the UI matches the
//!   chosen game's Steam app id on this computer.

use std::collections::HashMap;
use std::time::Duration;

use reqwest::blocking::{Client as Http, RequestBuilder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TIMEOUT: Duration = Duration::from_secs(15);
const SEAT_HEADER: &str = "x-seat";
/// The site keeps names this long.
const NAME_MAX: usize = 16;
const CODE_LENGTH: usize = 5;

/// A person's place in a squad.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub id: String,
    pub secret: String,
}

impl std::fmt::Debug for Seat {
    /// Without the secret: seats end up in logged values.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Seat({})", self.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Waiting for people; the host hasn't started the swiping.
    Lobby,
    Swiping,
    /// The game is chosen ([`Squad::game`]).
    Chosen,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Member {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub host: bool,
    /// Cards of the deck they have swiped.
    #[serde(default)]
    pub swiped: u32,
    /// They have the chosen game.
    #[serde(default)]
    pub have: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Deck {
    /// Changes when the cards do ([`Client::cards`] is asked again then).
    #[serde(default)]
    pub id: String,
    pub total: u32,
    pub matches: u32,
    /// The games everyone said yes to, by slug.
    #[serde(default)]
    pub matched: Vec<String>,
}

/// How the squad plays, set by the host.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Settings {
    /// "online", or "room": one screen, everyone beside it.
    #[serde(rename = "where")]
    pub place: String,
    /// People playing without a device of their own.
    pub extra: u32,
}

/// The last "pick one for us".
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Draw {
    pub slug: String,
    pub by: String,
    /// Counts the draws.
    pub n: u64,
    #[serde(default)]
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ChatLine {
    pub n: u64,
    /// The member's id.
    pub by: String,
    pub name: String,
    pub text: String,
}

/// A link another program handles (a mod manager's one-click install).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Install {
    pub label: String,
    pub url: String,
}

/// A card of the deck.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub slug: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub shots: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub price: Option<String>,
    #[serde(default)]
    pub rating: Option<String>,
    /// False: something is needed first, named in `tag`.
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub meta: String,
    #[serde(default)]
    pub picked_by: Vec<String>,
    #[serde(default)]
    pub steam_app_id: Option<u64>,
}

/// The deck to swipe and the person's own votes.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Cards {
    pub id: String,
    pub cards: Vec<Card>,
    #[serde(default)]
    pub votes: HashMap<String, bool>,
}

impl Cards {
    /// The first card without a vote.
    pub fn next(&self) -> Option<&Card> {
        self.cards
            .iter()
            .find(|c| !self.votes.contains_key(&c.slug))
    }
    pub fn card(&self, slug: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.slug == slug)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
}

/// A friend asks the person into a squad.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Invite {
    pub from: Person,
    /// The squad's code.
    pub squad: String,
    #[serde(default)]
    pub at: u64,
}

/// A crew: the people who play together, kept between evenings.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Crew {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub members: Vec<String>,
    /// The code of the squad it has running.
    #[serde(default)]
    pub squad: Option<String>,
}

/// The connected account.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Account {
    pub user: Person,
    #[serde(default)]
    pub friends: Vec<Person>,
    #[serde(default)]
    pub invites: Vec<Invite>,
    #[serde(default)]
    pub crews: Vec<Crew>,
}

/// What a person does from their seat.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// None takes a vote back.
    Vote(String, Option<bool>),
    Start,
    /// Other games for everyone.
    Redeal,
    /// "Pick one for us", from the games everyone liked.
    Draw,
    /// None goes back to the deck.
    Choose(Option<String>),
    Have(bool),
    Say(String),
    /// People playing without a device of their own.
    Extra(u32),
    /// "online" or "room".
    Place(&'static str),
    Remove(String),
}

impl Action {
    fn body(&self) -> Value {
        match self {
            Action::Vote(slug, like) => json!({ "action": "vote", "slug": slug, "like": like }),
            Action::Start => json!({ "action": "start" }),
            Action::Redeal => json!({ "action": "redeal" }),
            Action::Draw => json!({ "action": "draw" }),
            Action::Choose(slug) => json!({ "action": "choose", "slug": slug }),
            Action::Have(on) => json!({ "action": "have", "on": on }),
            Action::Say(text) => json!({ "action": "say", "text": text }),
            Action::Extra(n) => json!({ "action": "settings", "extra": n }),
            Action::Place(place) => json!({ "action": "settings", "where": place }),
            Action::Remove(id) => json!({ "action": "remove", "target": id }),
        }
    }
}

/// What stands between the squad and playing (a mod to install, …).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Catch {
    pub tag: String,
    pub text: String,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub install: Option<Install>,
    /// The page that explains it (a mod's).
    #[serde(default)]
    pub page: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Store {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub slug: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub steam_app_id: Option<u64>,
    #[serde(default)]
    pub catch: Option<Catch>,
    #[serde(default)]
    pub stores: Vec<Store>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Squad {
    pub code: String,
    pub version: u64,
    /// Its page, also the invitation.
    pub url: String,
    pub phase: Phase,
    /// The members and the people playing without a device.
    pub players: u32,
    /// The asker's own member id; none when they aren't in it (any more).
    #[serde(default)]
    pub you: Option<String>,
    pub members: Vec<Member>,
    #[serde(default)]
    pub settings: Settings,
    pub deck: Deck,
    #[serde(default)]
    pub draw: Option<Draw>,
    /// The lines newer than the one asked with.
    #[serde(default)]
    pub chat: Vec<ChatLine>,
    #[serde(default)]
    pub game: Option<Game>,
}

impl Squad {
    pub fn me(&self) -> Option<&Member> {
        let you = self.you.as_deref()?;
        self.members.iter().find(|m| m.id == you)
    }

    pub fn hosting(&self) -> bool {
        self.me().is_some_and(|m| m.host)
    }

    /// How many have the chosen game.
    pub fn have(&self) -> usize {
        self.members.iter().filter(|m| m.have).count()
    }
}

/// Why a request didn't do what it was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The squad ended, or there is none with that code.
    Ended,
    /// The seat is no longer in the squad (the host removed it).
    NotInSquad,
    /// The account is no longer connected (cut off on the site, or expired).
    NotConnected,
    /// The site refused, in its own words.
    Refused(String),
    /// No answer, or not one of the site's.
    Unreachable,
}

/// A poll's answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Poll {
    Unchanged,
    Changed(Box<Squad>),
}

#[derive(Deserialize)]
struct Entered {
    seat: Seat,
    squad: Squad,
}

/// `raw` as the site's base address, without a trailing slash: https, or
/// http on this computer (a local copy of the site).
pub fn parse_base(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let scheme = url.scheme() == "https" || (url.scheme() == "http" && local);
    (scheme && url.query().is_none() && url.fragment().is_none())
        .then(|| url.as_str().trim_end_matches('/').to_string())
}

/// The squad code in what a person typed or pasted: the code itself (any
/// case, spaces around) or an invitation link (`…/squad/ABCDE`).
pub fn parse_code(text: &str) -> Option<String> {
    let text = text.trim();
    let code = match text.rsplit_once("/squad/") {
        Some((_, rest)) => rest.split(['?', '#', '/']).next().unwrap_or_default(),
        None => text,
    }
    .to_ascii_uppercase();
    // no I, O, 0 or 1: the site leaves out what looks alike
    let fits = |c: char| matches!(c, 'A'..='H' | 'J'..='N' | 'P'..='Z' | '2'..='9');
    (code.len() == CODE_LENGTH && code.chars().all(fits)).then_some(code)
}

/// A ticket as the site makes them (32 characters of base64url).
pub fn is_ticket(text: &str) -> bool {
    text.len() == 32 && text.chars().all(is_base64url)
}

/// A code or a token as the site makes them (32 bytes in base64url).
pub fn is_code(text: &str) -> bool {
    text.len() == 43 && text.chars().all(is_base64url)
}

fn is_base64url(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// A fresh secret for one connection ([`Client::connect_page`]), kept until
/// its code comes back.
pub fn verifier() -> String {
    // two random UUIDs, drawn by the system: 244 random bits
    let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    encode(&[*a.as_bytes(), *b.as_bytes()].concat())
}

fn encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The site's address for one squad, with what the requests need.
#[derive(Clone)]
pub struct Client {
    base: String,
    http: Http,
}

impl Client {
    /// None when `base` is empty or no address of a site.
    pub fn new(base: &str) -> Option<Client> {
        let base = parse_base(base)?;
        crate::self_hosted::probe::ensure_crypto_provider();
        let http = Http::builder()
            .timeout(TIMEOUT)
            // a seat's header never follows a redirect to another host
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(crate::api::HydraApi::user_agent())
            .build()
            .ok()?;
        Some(Client { base, http })
    }

    /// The page where a squad starts. The fragment tells the page that Hydra
    /// is on this computer, so its squads offer the way back.
    pub fn start_page(&self) -> String {
        format!("{}/squad#hydra", self.base)
    }

    /// Where the person says yes to connecting their account. Only the hash
    /// of `verifier` leaves this computer, so the code that comes back is of
    /// use to nobody else.
    pub fn connect_page(&self, verifier: &str) -> String {
        let challenge = encode(&Sha256::digest(verifier.as_bytes()));
        format!("{}/connect?challenge={challenge}", self.base)
    }

    /// The token for a code from [`Self::connect_page`].
    pub fn token(&self, code: &str, verifier: &str) -> Result<(String, Person), Error> {
        #[derive(Deserialize)]
        struct Answer {
            token: String,
            user: Person,
        }
        let request = self
            .http
            .post(format!("{}/api/v1/token", self.base))
            .json(&json!({ "code": code, "verifier": verifier }));
        send::<Answer>(request).map(|a| (a.token, a.user))
    }

    /// Ends the connection on the site too.
    pub fn disconnect(&self, token: &str) -> Result<(), Error> {
        let request = self.http.delete(format!("{}/api/v1/token", self.base));
        send::<Value>(request.bearer_auth(token)).map(|_| ())
    }

    pub fn account(&self, token: &str) -> Result<Account, Error> {
        send(self.http.get(self.me_url()).bearer_auth(token))
    }

    /// Asks a friend into the squad.
    pub fn invite(&self, token: &str, friend: &str, squad: &str) -> Result<(), Error> {
        self.as_account(
            token,
            json!({ "action": "invite", "friend": friend, "room": squad }),
        )
        .map(|_| ())
    }

    pub fn dismiss_invite(&self, token: &str, friend: &str) -> Result<(), Error> {
        self.as_account(token, json!({ "action": "dismiss", "friend": friend }))
            .map(|_| ())
    }

    /// The code of the crew's running squad, opening one when none runs.
    pub fn crew_squad(&self, token: &str, crew: &str) -> Result<String, Error> {
        self.as_account(token, json!({ "action": "party", "crew": crew }))?
            .get("squad")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(Error::Ended)
    }

    /// Writes down that the crew played a game (once an evening, whoever
    /// says it).
    pub fn crew_played(&self, token: &str, crew: &str, slug: &str) -> Result<(), Error> {
        self.as_account(
            token,
            json!({ "action": "played", "crew": crew, "slug": slug }),
        )
        .map(|_| ())
    }

    /// Starts a squad. With a `token` the person comes as they are on the
    /// site, else as `name`.
    pub fn create(&self, token: Option<&str>, name: Option<&str>) -> Result<(Seat, Squad), Error> {
        let request = self
            .http
            .post(format!("{}/api/v1/squads", self.base))
            .json(&json!({ "name": shown_name(name) }));
        entered(with_token(request, token))
    }

    pub fn join(
        &self,
        code: &str,
        token: Option<&str>,
        name: Option<&str>,
    ) -> Result<(Seat, Squad), Error> {
        let body = json!({ "action": "join", "name": shown_name(name) });
        entered(with_token(self.post(code, body), token))
    }

    /// Takes over the seat a browser made a ticket for.
    pub fn redeem(&self, code: &str, ticket: &str) -> Result<(Seat, Squad), Error> {
        entered(self.post(code, json!({ "action": "redeem", "ticket": ticket })))
    }

    /// A ticket for a browser.
    pub fn ticket(&self, code: &str, seat: &Seat) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Answer {
            ticket: String,
        }
        send::<Answer>(with_seat(
            self.post(code, json!({ "action": "ticket" })),
            seat,
        ))
        .map(|a| a.ticket)
    }

    pub fn leave(&self, code: &str, seat: &Seat) -> Result<(), Error> {
        send::<Value>(with_seat(
            self.post(code, json!({ "action": "leave" })),
            seat,
        ))
        .map(|_| ())
    }

    /// Does `action`; the squad as it is after it, with the chat lines newer
    /// than `chat`.
    pub fn act(&self, code: &str, seat: &Seat, action: &Action, chat: u64) -> Result<Squad, Error> {
        #[derive(Deserialize)]
        struct Answer {
            squad: Squad,
        }
        let request = self
            .http
            .post(format!("{}?chat={chat}", self.squad_url(code)))
            .json(&action.body());
        send::<Answer>(with_seat(request, seat)).map(|a| a.squad)
    }

    /// The squad now, unless it is still at `version`.
    pub fn poll(
        &self,
        code: &str,
        seat: &Seat,
        version: Option<u64>,
        chat: u64,
    ) -> Result<Poll, Error> {
        #[derive(Deserialize)]
        struct Answer {
            squad: Option<Box<Squad>>,
        }
        let version = version.map(|v| format!("&v={v}")).unwrap_or_default();
        let url = format!("{}?chat={chat}{version}", self.squad_url(code));
        let answer: Answer = send(with_seat(self.http.get(url), seat))?;
        Ok(match answer.squad {
            None => Poll::Unchanged,
            Some(squad) if squad.you.is_none() => return Err(Error::NotInSquad),
            Some(squad) => Poll::Changed(squad),
        })
    }

    pub fn cards(&self, code: &str, seat: &Seat) -> Result<Cards, Error> {
        send(with_seat(
            self.http.get(format!("{}/deck", self.squad_url(code))),
            seat,
        ))
    }

    fn me_url(&self) -> String {
        format!("{}/api/v1/me", self.base)
    }

    fn as_account(&self, token: &str, body: Value) -> Result<Value, Error> {
        send(self.http.post(self.me_url()).bearer_auth(token).json(&body))
    }

    fn squad_url(&self, code: &str) -> String {
        format!("{}/api/v1/squads/{code}", self.base)
    }

    fn post(&self, code: &str, body: Value) -> RequestBuilder {
        self.http.post(self.squad_url(code)).json(&body)
    }
}

fn with_token(request: RequestBuilder, token: Option<&str>) -> RequestBuilder {
    match token {
        Some(token) => request.bearer_auth(token),
        None => request,
    }
}

fn with_seat(request: RequestBuilder, seat: &Seat) -> RequestBuilder {
    request.header(SEAT_HEADER, format!("{}.{}", seat.id, seat.secret))
}

/// The person's name as the site takes it; empty: it gives them one.
fn shown_name(name: Option<&str>) -> String {
    name.unwrap_or_default()
        .trim()
        .chars()
        .take(NAME_MAX)
        .collect()
}

fn entered(request: RequestBuilder) -> Result<(Seat, Squad), Error> {
    send::<Entered>(request).map(|e| (e.seat, e.squad))
}

fn send<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, Error> {
    let response = request.send().map_err(|error| {
        log::warn!(target: "come2play", "request failed: {}", error.without_url());
        Error::Unreachable
    })?;
    let status = response.status();
    if status.is_success() {
        return response.json().map_err(|error| {
            log::warn!(target: "come2play", "unreadable answer: {}", error.without_url());
            Error::Unreachable
        });
    }
    let said = response.json::<Value>().ok();
    let said = said.as_ref().and_then(|v| v.get("error")?.as_str());
    log::warn!(target: "come2play", "refused: HTTP {} {}", status.as_u16(), said.unwrap_or_default());
    Err(match (status.as_u16(), said) {
        // only the site's own 404 ends a squad, not a proxy's or a wrong
        // address's
        (404, Some(_)) => Error::Ended,
        (401, Some(_)) => Error::NotConnected,
        (403, Some(_)) => Error::NotInSquad,
        (400..500, Some(text)) => Error::Refused(text.to_string()),
        _ => Error::Unreachable,
    })
}

/// Something the person may want to hear about while Hydra is in the
/// background.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Joined(String),
    SwipingStarted,
    GameChosen(String),
    /// Everyone has the chosen game (its title).
    EveryoneReady(String),
}

/// What happened between two states of the same squad, most important last
/// and nothing about what the person did themselves.
pub fn events(old: &Squad, new: &Squad) -> Vec<Event> {
    let mut out: Vec<Event> = new
        .members
        .iter()
        .filter(|m| new.you.as_deref() != Some(&m.id) && !old.members.iter().any(|o| o.id == m.id))
        .map(|m| Event::Joined(m.name.clone()))
        .collect();
    if old.phase == Phase::Lobby && new.phase == Phase::Swiping {
        out.push(Event::SwipingStarted);
    }
    if let Some(game) = &new.game {
        if old.game.as_ref().map(|g| &g.url) != Some(&game.url) {
            out.push(Event::GameChosen(game.title.clone()));
        }
        let all =
            |s: &Squad| s.game.is_some() && s.members.len() > 1 && s.have() == s.members.len();
        if all(new) && !all(old) {
            out.push(Event::EveryoneReady(game.title.clone()));
        }
    }
    out
}

/// How long to wait before the next poll. A squad on screen moves quickly;
/// in the background and after failures the site is asked less often.
pub fn poll_delay(active: bool, failures: u32) -> Duration {
    let base = if active { 3 } else { 15 };
    Duration::from_secs((base << failures.min(4)).min(120))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::test_server::serve_requests;

    const TICKET: &str = "abcdefghijklmnopqrstuvwxyz_-0123";

    fn squad(phase: &str, members: Value, game: Value) -> Value {
        json!({
            "code": "ABCDE", "version": 3, "url": "https://site.example/squad/ABCDE",
            "phase": phase, "players": 2, "you": "me", "members": members,
            "deck": { "total": 30, "matches": 1 }, "game": game,
            "later": "a field this version doesn't know"
        })
    }
    fn member(id: &str, have: bool) -> Value {
        json!({ "id": id, "name": id, "host": id == "me", "swiped": 2, "have": have })
    }
    fn valheim() -> Value {
        json!({ "slug": "valheim", "title": "Valheim", "url": "https://site.example/games/valheim",
                "steamAppId": 892970, "catch": null,
                "stores": [{ "name": "PC · Steam", "url": "https://store.steampowered.com/app/892970/" }] })
    }
    fn parsed(value: Value) -> Squad {
        serde_json::from_value(value).unwrap()
    }
    fn seat() -> Seat {
        Seat {
            id: "me".into(),
            secret: "s3cret".into(),
        }
    }
    fn against(status: u16, body: Value) -> Client {
        let (base, _) = serve_requests(move |_| (status, body.to_string()));
        Client::new(&base).unwrap()
    }

    #[test]
    fn a_base_is_https_or_this_computer() {
        assert_eq!(
            parse_base(" https://site.example/ ").as_deref(),
            Some("https://site.example")
        );
        assert_eq!(
            parse_base("http://localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        for bad in [
            "",
            "site.example",
            "http://site.example",
            "file:///x",
            "https://a.b/?x=1",
        ] {
            assert_eq!(parse_base(bad), None, "{bad}");
        }
        assert!(Client::new("").is_none());
    }

    #[test]
    fn a_code_is_read_from_text_or_an_invitation() {
        for text in [
            "abcde",
            " ABCDE ",
            "https://site.example/squad/ABCDE",
            "https://site.example/pl/squad/abcde?x=1#y",
        ] {
            assert_eq!(parse_code(text).as_deref(), Some("ABCDE"), "{text}");
        }
        // look-alikes, wrong lengths, other pages
        for text in [
            "",
            "ABCD",
            "ABCDEF",
            "ABCD0",
            "ABCDI",
            "../..",
            "https://x.y/games/abcde",
        ] {
            assert_eq!(parse_code(text), None, "{text}");
        }
    }

    #[test]
    fn a_ticket_has_one_shape() {
        assert!(is_ticket(TICKET));
        assert!(!is_ticket("short"));
        assert!(!is_ticket(&TICKET.replace('_', "&")));
    }

    #[test]
    fn entering_a_squad_gives_the_seat() {
        let body = json!({ "seat": { "id": "me", "secret": "s3cret" },
                           "squad": squad("chosen", json!([member("me", false)]), valheim()) });
        let (base, log) = serve_requests(move |_| (200, body.to_string()));
        let client = Client::new(&base).unwrap();
        let (got, squad) = client
            .join("ABCDE", None, Some("  A name longer than the site keeps "))
            .unwrap();
        assert_eq!(got, seat());
        assert_eq!(squad.game.unwrap().steam_app_id, Some(892970));
        client.redeem("ABCDE", TICKET).unwrap();
        client.create(Some("tok"), None).unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log[0].path, "/api/v1/squads/ABCDE");
        assert_eq!(
            log[0].body,
            json!({ "action": "join", "name": "A name longer th" })
        );
        assert_eq!(log[1].body, json!({ "action": "redeem", "ticket": TICKET }));
        assert_eq!(log[2].path, "/api/v1/squads");
        assert_eq!(log[2].body, json!({ "name": "" }));
    }

    #[test]
    fn a_poll_sends_the_version_and_tells_what_changed() {
        let (base, log) = serve_requests(|r| {
            let body = if r.path.ends_with("?chat=7&v=3") {
                json!({ "unchanged": true, "version": 3 })
            } else {
                json!({ "squad": squad("lobby", json!([member("me", false)]), Value::Null) })
            };
            (200, body.to_string())
        });
        let client = Client::new(&base).unwrap();
        assert!(
            matches!(client.poll("ABCDE", &seat(), None, 0), Ok(Poll::Changed(s)) if s.version == 3)
        );
        assert_eq!(
            client.poll("ABCDE", &seat(), Some(3), 7),
            Ok(Poll::Unchanged)
        );
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_removed_member_is_told_so() {
        let mut gone = squad("lobby", json!([member("other", false)]), Value::Null);
        gone["you"] = Value::Null;
        let client = against(200, json!({ "squad": gone }));
        assert_eq!(
            client.poll("ABCDE", &seat(), None, 0),
            Err(Error::NotInSquad)
        );
    }

    #[test]
    fn refusals_are_told_apart() {
        let said = json!({ "error": "This squad is full." });
        let ask = |status, body: &Value| against(status, body.clone()).leave("ABCDE", &seat());
        assert_eq!(ask(404, &said), Err(Error::Ended));
        assert_eq!(ask(403, &said), Err(Error::NotInSquad));
        assert_eq!(
            ask(409, &said),
            Err(Error::Refused("This squad is full.".into()))
        );
        assert_eq!(ask(500, &said), Err(Error::Unreachable));
        // someone else's 404 (a proxy, a wrong address) doesn't end the squad
        assert_eq!(ask(404, &Value::Null), Err(Error::Unreachable));
    }

    #[test]
    fn a_connection_sends_only_the_hash_of_its_secret() {
        let client = Client::new("https://site.example").unwrap();
        // RFC 7636, appendix B
        assert_eq!(
            client.connect_page("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "https://site.example/connect?challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (a, b) = (verifier(), verifier());
        assert!(is_code(&a) && a != b);
    }

    #[test]
    fn a_cut_off_account_is_told_apart() {
        let client = against(401, json!({ "error": "Connect Hydra again." }));
        assert_eq!(client.account("tok"), Err(Error::NotConnected));
    }

    #[test]
    fn actions_are_written_as_the_site_reads_them() {
        let body = |a: Action| a.body();
        assert_eq!(
            body(Action::Vote("valheim".into(), Some(false))),
            json!({ "action": "vote", "slug": "valheim", "like": false })
        );
        assert_eq!(
            body(Action::Vote("valheim".into(), None)),
            json!({ "action": "vote", "slug": "valheim", "like": null })
        );
        assert_eq!(
            body(Action::Choose(None)),
            json!({ "action": "choose", "slug": null })
        );
        assert_eq!(
            body(Action::Extra(3)),
            json!({ "action": "settings", "extra": 3 })
        );
    }

    #[test]
    fn the_next_card_is_the_first_without_a_vote() {
        let card = |slug: &str| json!({ "slug": slug, "title": slug, "url": "https://x.y" });
        let deck: Cards = serde_json::from_value(
            json!({ "id": "2-x", "cards": [card("a"), card("b")], "votes": { "a": false } }),
        )
        .unwrap();
        assert_eq!(deck.next().unwrap().slug, "b");
    }

    #[test]
    fn a_seat_never_prints_its_secret() {
        assert!(!format!("{:?}", seat()).contains("s3cret"));
    }

    #[test]
    fn events_leave_out_what_the_person_did() {
        let me = || json!([member("me", false)]);
        let lobby = parsed(squad("lobby", me(), Value::Null));
        assert!(events(&lobby, &lobby).is_empty());
        let two = json!([member("me", false), member("Ola", false)]);
        let swiping = parsed(squad("swiping", two.clone(), Value::Null));
        assert_eq!(
            events(&lobby, &swiping),
            [Event::Joined("Ola".into()), Event::SwipingStarted]
        );
        let chosen = parsed(squad("chosen", two, valheim()));
        assert_eq!(
            events(&swiping, &chosen),
            [Event::GameChosen("Valheim".into())]
        );
        let ready = parsed(squad(
            "chosen",
            json!([member("me", true), member("Ola", true)]),
            valheim(),
        ));
        assert_eq!(
            events(&chosen, &ready),
            [Event::EveryoneReady("Valheim".into())]
        );
        assert!(events(&ready, &ready).is_empty());
    }

    #[test]
    fn polls_slow_down_in_the_background_and_after_failures() {
        let secs = |active, failures| poll_delay(active, failures).as_secs();
        assert_eq!((secs(true, 0), secs(false, 0)), (3, 15));
        assert_eq!((secs(true, 2), secs(false, 9)), (12, 120));
    }
}
