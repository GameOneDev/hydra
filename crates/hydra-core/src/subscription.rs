//! The stored user's Hydra Cloud subscription, for the features that need it
//! (emulation saves, souvenirs).
//!
//! Fork: while a self-hosted server is set up, `/profile/me` carries a
//! synthetic subscription (`self_hosted::subscription`). [`is_active`] counts
//! it (the server provides the feature); [`is_real_active`] doesn't, for the
//! features only official Hydra provides.

use hydra_db::{Db, keys};
use serde_json::Value;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// `user.subscription.expiresAt` is in the future. Fork: the synthetic
/// subscription counts only while a self-hosted server is set up (a stored
/// user can outlive the server).
pub fn is_active(user: &Value) -> bool {
    if is_self_hosted(user) && !crate::self_hosted::is_enabled() {
        return false;
    }
    user.get("subscription")
        .and_then(|s| s.get("expiresAt"))
        .and_then(Value::as_str)
        .and_then(crate::library::parse_iso_millis)
        .is_some_and(|expires| expires > now_ms())
}

/// The stored user's subscription is active (`expiresAt` in the future): the
/// cached `userDetails` in localStorage, else the `user` LevelDB key.
pub fn has_active_subscription(db: &Db) -> bool {
    stored_user(db).is_some_and(|user| is_active(&user))
}

/// Fork: the user's subscription is the self-hosted server's synthetic one.
pub fn is_self_hosted(user: &Value) -> bool {
    user.get("subscription")
        .is_some_and(crate::self_hosted::subscription::is_synthetic)
}

/// Fork: a real Hydra Cloud subscription is active (never the synthetic
/// one), for the features only official Hydra provides.
pub fn is_real_active(user: &Value) -> bool {
    !is_self_hosted(user) && is_active(user)
}

/// Fork: [`has_active_subscription`], counting only a real subscription.
pub fn has_real_active_subscription(db: &Db) -> bool {
    stored_user(db).is_some_and(|user| is_real_active(&user))
}

fn stored_user(db: &Db) -> Option<Value> {
    db.get_in::<String>(keys::LOCAL_STORAGE, "userDetails")
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .or_else(|| db.get::<Value>(keys::USER))
}

#[cfg(test)]
mod fork_tests {
    use super::*;
    use crate::self_hosted::{self, State, subscription::synthetic};
    use serde_json::json;

    fn with_server<R>(f: impl FnOnce() -> R) -> R {
        let state = State {
            url: Some("https://cloud.example.com".into()),
            capabilities: None,
        };
        self_hosted::with_test_state(state, f)
    }

    #[test]
    fn the_synthetic_subscription_counts_only_with_a_server() {
        let user = json!({ "subscription": synthetic() });
        with_server(|| {
            assert!(is_active(&user));
            assert!(!is_real_active(&user));
        });
        self_hosted::with_test_state(State::default(), || {
            assert!(!is_active(&user));
            assert!(!is_real_active(&user));
        });
    }

    #[test]
    fn a_real_subscription_counts_everywhere() {
        let user =
            json!({ "subscription": { "id": "s", "expiresAt": "2999-01-01T00:00:00.000Z" } });
        with_server(|| {
            assert!(is_active(&user));
            assert!(is_real_active(&user));
        });
        let expired =
            json!({ "subscription": { "id": "s", "expiresAt": "2001-01-01T00:00:00.000Z" } });
        assert!(!is_real_active(&expired));
    }
}
