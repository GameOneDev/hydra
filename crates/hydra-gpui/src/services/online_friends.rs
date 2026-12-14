//! Fork: the friends online now, for the title bar's friends bar
//! ([`crate::online_friends_bar`]).
//!
//! The list rides the online count upstream already keeps
//! (`realtime::refresh_friends_online`, throttled and called on connect,
//! presence, game sessions and friend actions). Every count it reports passes
//! through [`on_online_count`]: a count of 0, or a signed-out session, clears
//! the list without a request; any other count fetches one page of
//! `/profile/friends` (50, as v4; with v5's `shop` params, so a
//! friend's Classics game shows) and keeps the friends who are online. There
//! is no timer: v5 stopped polling the friends list.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, AppContext, Entity, Global, RenderImage};
use hydra_core::api::Options;
use hydra_core::chat::{ProfileFriends, UserFriend};

use crate::{app, ui_thread};

/// v4's page: the bar shows at most this many friends.
const PAGE_SIZE: u32 = 50;
/// The avatar's side in the bar.
pub const AVATAR_SIZE: u32 = 18;
/// The game icon's side in the bar.
pub const GAME_ICON_SIZE: u32 = 12;

#[derive(Default)]
pub struct OnlineFriends {
    pub friends: Vec<UserFriend>,
    /// The session (`HydraApi::auth_generation`) the list was fetched for.
    auth: u64,
    /// Loaded pictures by URL (avatars and game icons).
    pub images: HashMap<String, Arc<RenderImage>>,
    requested: std::collections::HashSet<String>,
}

impl OnlineFriends {
    /// The friends to draw in the session `auth`: none from another one (a
    /// sign-out or another account's sign-in never shows the last list).
    pub fn shown(&self, auth: u64) -> &[UserFriend] {
        if self.auth == auth {
            &self.friends
        } else {
            &[]
        }
    }

    /// The picture at `url`, asked for once.
    pub fn image(&self, url: Option<&str>) -> Option<Arc<RenderImage>> {
        self.images.get(url?).cloned()
    }
}

struct OnlineFriendsGlobal(Entity<OnlineFriends>);

impl Global for OnlineFriendsGlobal {}

thread_local! {
    /// Bumped by every count: an older answer never replaces a newer one.
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// Called from `services::self_hosted::install`, before any count arrives.
pub fn install(cx: &mut App) {
    let entity = cx.new(|_| OnlineFriends::default());
    cx.set_global(OnlineFriendsGlobal(entity));
}

pub fn entity(cx: &App) -> Option<Entity<OnlineFriends>> {
    cx.try_global::<OnlineFriendsGlobal>().map(|g| g.0.clone())
}

/// The friends to show from one page: online ones, in the order the API
/// gave, without the Hydra team's accounts (they have no presence).
pub fn online_only(page: Vec<UserFriend>) -> Vec<UserFriend> {
    page.into_iter()
        .filter(|f| f.online() && !f.is_hydra_account())
        .collect()
}

/// What a count asks for: a fetch, or a clear with no request.
#[derive(Debug, PartialEq)]
enum Next {
    Clear,
    Fetch,
}

fn next(count: u32, signed_in: bool) -> Next {
    if count == 0 || !signed_in {
        Next::Clear
    } else {
        Next::Fetch
    }
}

/// Hooked at the top of `realtime::set_online`: every online count upstream
/// learns, including the 0 of a signed-out session.
pub fn on_online_count(count: u32, cx: &mut App) {
    let Some(entity) = entity(cx) else { return };
    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let api = app::api();
    let auth = api.auth_generation();
    if next(count, api.is_logged_in()) == Next::Clear {
        set(&entity, Vec::new(), auth, cx);
        return;
    }
    if hydra_core::test_mode::skip("online friends (GET /profile/friends)") {
        return;
    }
    ui_thread::spawn(
        "online-friends",
        move || {
            api.get(
                // v5's own list path: Classics' current games included
                hydra_core::chat::PROFILE_FRIENDS_PATH,
                &[("take", PAGE_SIZE.to_string()), ("skip", "0".into())],
                Options::default(),
            )
            .ok()
            .and_then(|answer| serde_json::from_value::<ProfileFriends>(answer).ok())
        },
        move |page, cx| {
            // a newer count was reported, or the session ended (or another
            // account signed in) meanwhile
            if GENERATION.with(Cell::get) != generation
                || !app::api().is_generation_current(auth)
                || !app::api().is_logged_in()
            {
                return;
            }
            // a failed request keeps what is shown; the next count retries
            let Some(page) = page else { return };
            let Some(state) = self::entity(cx) else {
                return;
            };
            set(&state, online_only(page.friends), auth, cx);
        },
    );
}

fn set(entity: &Entity<OnlineFriends>, friends: Vec<UserFriend>, auth: u64, cx: &mut App) {
    let mut wanted = Vec::new();
    entity.update(cx, |state, cx| {
        if state.friends == friends && state.auth == auth {
            return;
        }
        state.auth = auth;
        for friend in &friends {
            let avatar = friend
                .profile_image_url
                .as_deref()
                .map(|u| (u, AVATAR_SIZE));
            let icon = friend
                .current_game
                .as_ref()
                .and_then(|g| g.icon_url.as_deref())
                .map(|u| (u, GAME_ICON_SIZE));
            for (url, size) in avatar.into_iter().chain(icon) {
                if !url.is_empty() && state.requested.insert(url.to_string()) {
                    wanted.push((url.to_string(), size));
                }
            }
        }
        state.friends = friends;
        cx.notify();
    });
    for (url, size) in wanted {
        let key = url.clone();
        crate::images::load_square(url, size, cx, move |image, cx| {
            if let Some(state) = self::entity(cx) {
                state.update(cx, |state, cx| {
                    state.images.insert(key, image);
                    cx.notify();
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friend(id: &str, online: Option<bool>, official: bool) -> UserFriend {
        UserFriend {
            id: id.into(),
            display_name: id.into(),
            is_online: online,
            is_official: official,
            ..Default::default()
        }
    }

    #[test]
    fn only_online_friends_are_kept_in_order() {
        let page = vec![
            friend("a", Some(true), false),
            friend("b", Some(false), false),
            friend("c", None, false),
            friend("d", Some(true), true),
            friend("e", Some(true), false),
        ];
        let ids: Vec<_> = online_only(page).into_iter().map(|f| f.id).collect();
        assert_eq!(ids, ["a", "e"]);
    }

    #[test]
    fn a_list_shows_only_in_the_session_it_was_fetched_for() {
        let state = OnlineFriends {
            friends: vec![friend("a", Some(true), false)],
            auth: 4,
            ..Default::default()
        };
        assert_eq!(state.shown(4).len(), 1);
        assert!(state.shown(5).is_empty());
    }

    #[test]
    fn no_one_online_or_signed_out_sends_no_request() {
        assert_eq!(next(0, true), Next::Clear);
        assert_eq!(next(3, false), Next::Clear);
        assert_eq!(next(1, true), Next::Fetch);
    }
}
