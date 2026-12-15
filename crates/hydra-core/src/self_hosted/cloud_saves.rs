//! Fork: which cloud saves v2 a self-hosted server can store, by shop
//! (v4's `getCloudSaveV2FeaturesForShop`): every game needs
//! `cloud-saves-v2`, an Epic game also `cloud-saves-v2-epic`, a
//! recompilation port also `cloud-saves-v2-recompilation`. The router only
//! sees the path (the shop travels in the body), so the cloud save engine
//! asks here before it syncs (`eligibility::is_v2_supported`).
//!
//! Without a server official Hydra has them all. A server too old for
//! launcher 5.x has none of them ([`super::compat`]: they ride on `V2`).

use super::State;

pub const V2: &str = "cloud-saves-v2";
pub const V2_EPIC: &str = "cloud-saves-v2-epic";
pub const V2_RECOMPILATION: &str = "cloud-saves-v2-recompilation";
/// v1 backups (the Cloud Save Manager's legacy part).
pub const LEGACY: &str = "cloud-saves-legacy";

/// The features a game's v2 cloud save needs.
pub fn v2_features(shop: &str, is_recompilation: bool) -> &'static [&'static str] {
    if is_recompilation {
        &[V2, V2_RECOMPILATION]
    } else if shop == "epic" {
        &[V2, V2_EPIC]
    } else {
        &[V2]
    }
}

/// `state` can store this game's v2 cloud save.
pub fn state_supports_v2(state: &State, shop: &str, is_recompilation: bool) -> bool {
    v2_features(shop, is_recompilation)
        .iter()
        .all(|feature| state.supports(feature))
}

/// Without waiting (the UI): unknown until the server's first answer.
pub fn supports_v2(shop: &str, is_recompilation: bool) -> bool {
    state_supports_v2(&super::state(), shop, is_recompilation)
}

/// After the server's first probe (up to 12 s), so a sync at startup isn't
/// skipped only because the server hasn't answered yet. Worker threads.
pub fn supports_v2_after_probe(shop: &str, is_recompilation: bool) -> bool {
    super::wait_for_first_probe();
    supports_v2(shop, is_recompilation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::self_hosted::compat::V2_STABLE_IDS;
    use crate::self_hosted::test_server::server_state;

    const URL: &str = "https://cloud.example.com";

    #[test]
    fn a_test_run_never_sends_the_managers_writes() {
        use crate::test_mode::is_pressed_account_write;
        for (method, path) in [
            ("DELETE", "/profile/cloud-saves/snapshots/abc"),
            ("POST", "/profile/cloud-saves/snapshots/abc/restore"),
            ("PUT", "/profile/games/artifacts/abc/unfreeze"),
            ("POST", "/profile/games/artifacts/abc/download"),
        ] {
            assert!(is_pressed_account_write(method, path), "{method} {path}");
        }
        // the syncs' own requests still go
        assert!(!is_pressed_account_write(
            "GET",
            "/profile/cloud-saves/snapshots/abc"
        ));
        assert!(!is_pressed_account_write(
            "POST",
            "/profile/cloud-saves/snapshots"
        ));
    }

    #[test]
    fn each_shop_needs_its_features() {
        // official Hydra has them all
        let official = State::default();
        for (shop, recompilation) in [("steam", false), ("epic", false), ("launchbox", true)] {
            assert!(state_supports_v2(&official, shop, recompilation));
        }
        let basic = server_state(URL, &[V2, V2_STABLE_IDS]);
        assert!(state_supports_v2(&basic, "steam", false));
        assert!(!state_supports_v2(&basic, "epic", false));
        assert!(!state_supports_v2(&basic, "steam", true));
        let all = server_state(URL, &[V2, V2_EPIC, V2_RECOMPILATION, V2_STABLE_IDS]);
        assert!(state_supports_v2(&all, "epic", false));
        assert!(state_supports_v2(&all, "steam", true));
        // a recompilation needs v2 too
        assert!(!state_supports_v2(
            &server_state(URL, &[V2_RECOMPILATION, V2_STABLE_IDS]),
            "steam",
            true
        ));
    }

    #[test]
    fn nothing_before_the_servers_answer() {
        let unknown = State {
            url: Some(URL.into()),
            capabilities: None,
        };
        assert!(!state_supports_v2(&unknown, "steam", false));
        let mut stale = server_state("https://other.example.com", &[V2, V2_STABLE_IDS]);
        stale.url = Some(URL.into());
        assert!(!state_supports_v2(&stale, "steam", false));
    }
}
