//! Fork: a beta build turns "Get updates early" on for its user, once.
//!
//! The setting is off by default (and the Electron app it imports from has
//! none), and with it off Hydra reads only the release GitHub marks "Latest",
//! the stable one, which is older than any beta of the next version. So a
//! beta install would never take the next beta. On a prerelease version
//! (`5.0.2-beta.1`), when the preference was never set, it's stored as on:
//! the Settings checkbox shows it, and a user who turns it off keeps it off
//! (they move to the next stable release when it's out).

use serde_json::{Map, Value};

use super::app_update::EARLY_ACCESS_PREF;
use crate::app;
use hydra_db::keys;

/// At startup, before the first update check.
pub fn init() {
    let mut prefs = super::prefs::get();
    if needs_default(hydra_core::config::app_version(), &prefs) {
        prefs.insert(EARLY_ACCESS_PREF.into(), Value::Bool(true));
        match app::db().put(keys::USER_PREFERENCES, &prefs) {
            Ok(()) => log::info!("Beta version: \"Get updates early\" turned on"),
            Err(error) => log::warn!("Couldn't turn on \"Get updates early\": {error}"),
        }
    }
}

/// A prerelease version (semver: a `-` before any `+` build metadata) and
/// the preference never set.
fn needs_default(version: &str, prefs: &Map<String, Value>) -> bool {
    let core = version.split('+').next().unwrap_or_default();
    core.contains('-') && !prefs.contains_key(EARLY_ACCESS_PREF)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prefs(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn a_beta_turns_it_on_once() {
        assert!(needs_default("5.0.2-beta.1", &prefs(json!({}))));
        assert!(needs_default(
            "5.0.2-beta.1+abc",
            &prefs(json!({ "other": 1 }))
        ));
        // set by the user (or an earlier start): kept, on or off
        assert!(!needs_default(
            "5.0.2-beta.1",
            &prefs(json!({ EARLY_ACCESS_PREF: false }))
        ));
        assert!(!needs_default(
            "5.0.2-beta.1",
            &prefs(json!({ EARLY_ACCESS_PREF: true }))
        ));
    }

    #[test]
    fn a_stable_version_leaves_it_alone() {
        assert!(!needs_default("5.0.2", &prefs(json!({}))));
        assert!(!needs_default("5.0.2+build-1", &prefs(json!({}))));
    }
}
