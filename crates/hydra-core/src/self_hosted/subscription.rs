//! The synthetic subscription. While a server is set up, `GET /profile/me`
//! carries one (unless the account has a real active subscription, which is
//! never replaced), so upstream's ~40 Hydra Cloud gates open for the
//! features the server provides. The features only official Hydra provides
//! check the real subscription instead (`crate::subscription::is_real_active`;
//! the list is in [`super::subscription_gates`]).
//!
//! The marker is the object's own id, so it survives every store (`user`,
//! `userDetails`, the session) with no extra state. The expiry is fixed, so
//! the stored user doesn't change on every refresh. (Souvenirs don't take
//! it alone: they need a server offering them, see
//! `super::souvenirs::allows`.)

use serde_json::{Value, json};

/// The id (and plan id) of the synthetic subscription.
pub const ID: &str = "self-hosted";
/// Where the official answer's own `subscription` is kept beside it.
pub const REAL_KEY: &str = "selfHostedRealSubscription";
pub const EXPIRES_AT: &str = "2999-12-31T00:00:00.000Z";

pub fn synthetic() -> Value {
    json!({
        "id": ID,
        "status": "active",
        "plan": { "id": ID, "name": "Self-hosted" },
        "expiresAt": EXPIRES_AT,
    })
}

/// `subscription` is the synthetic one.
pub fn is_synthetic(subscription: &Value) -> bool {
    subscription.get("id").and_then(Value::as_str) == Some(ID)
}

/// The bare path is `/profile/me`.
pub fn is_me_path(path: &str) -> bool {
    path.split('?').next() == Some("/profile/me")
}

/// Puts the synthetic subscription into a `/profile/me` answer, keeping the
/// official one under [`REAL_KEY`]. A real active subscription stays.
pub fn inject(me: &mut Value) {
    let Some(user) = me.as_object_mut() else {
        return;
    };
    let real = user.get("subscription").cloned().unwrap_or(Value::Null);
    user.insert(REAL_KEY.into(), real.clone());
    if crate::subscription::is_active(&json!({ "subscription": real })) && !is_synthetic(&real) {
        return;
    }
    user.insert("subscription".into(), synthetic());
}

/// Takes the synthetic subscription back out of a stored user (the server
/// was removed): the official one kept under [`REAL_KEY`] returns. True when
/// it changed `user`.
pub fn strip(user: &mut Value) -> bool {
    let Some(map) = user.as_object_mut() else {
        return false;
    };
    if !map.get("subscription").is_some_and(is_synthetic) {
        return false;
    }
    let real = map.remove(REAL_KEY).unwrap_or(Value::Null);
    map.insert("subscription".into(), real);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_without_a_subscription_gets_the_synthetic_one() {
        let mut me = json!({ "id": "u1", "subscription": null });
        inject(&mut me);
        assert!(is_synthetic(&me["subscription"]));
        assert_eq!(me[REAL_KEY], Value::Null);
        assert_eq!(me["subscription"]["expiresAt"], EXPIRES_AT);
    }

    #[test]
    fn an_expired_subscription_is_replaced_and_kept_aside() {
        let expired = json!({ "id": "sub", "expiresAt": "2001-01-01T00:00:00.000Z" });
        let mut me = json!({ "id": "u1", "subscription": expired.clone() });
        inject(&mut me);
        assert!(is_synthetic(&me["subscription"]));
        assert_eq!(me[REAL_KEY], expired);
    }

    #[test]
    fn a_real_active_subscription_is_never_replaced() {
        let real = json!({ "id": "sub", "expiresAt": "2999-01-01T00:00:00.000Z" });
        let mut me = json!({ "id": "u1", "subscription": real.clone() });
        inject(&mut me);
        assert_eq!(me["subscription"], real);
    }

    #[test]
    fn the_injection_is_the_same_every_time() {
        let mut first = json!({ "id": "u1" });
        let mut second = json!({ "id": "u1" });
        inject(&mut first);
        inject(&mut second);
        assert_eq!(first, second);
    }

    #[test]
    fn stripping_brings_the_real_one_back() {
        let expired = json!({ "id": "sub", "expiresAt": "2001-01-01T00:00:00.000Z" });
        let mut me = json!({ "id": "u1", "subscription": expired.clone() });
        inject(&mut me);
        assert!(strip(&mut me));
        assert_eq!(me["subscription"], expired);
        assert!(me.get(REAL_KEY).is_none());
        // nothing to strip from a real one
        assert!(!strip(&mut me));
        let mut none = json!({ "id": "u1" });
        inject(&mut none);
        assert!(strip(&mut none));
        assert_eq!(none["subscription"], Value::Null);
    }

    #[test]
    fn only_the_bare_me_path_matches() {
        assert!(is_me_path("/profile/me"));
        assert!(is_me_path("/profile/me?includeWorkwondersJwt=false"));
        assert!(!is_me_path("/profile/me/x"));
        assert!(!is_me_path("/profile/meow"));
    }
}
