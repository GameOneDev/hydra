// The release feed is build-time configuration, like hydra-core's API URLs:
// from the environment, else from the repository's `.env` (never committed).
// Empty means no feed: the updater stays off.

use std::path::Path;

include!("../../tools/build-support/dotenv.rs");

const KEYS: &[&str] = &[
    // the folder holding latest.yml / latest-linux.yml and the release files
    "HYDRA_UPDATE_FEED_URL",
    // base64 Ed25519 public key; when set, every feed file must be signed
    "HYDRA_UPDATE_PUBLIC_KEY",
    // the page the "manual only" card opens (else derived from a GitHub feed)
    "HYDRA_UPDATE_RELEASES_URL",
    // fork: the signed release feed (the envelope of the newest stable and
    // beta manifests); empty = no release feed. Never hydra-api's: that one
    // carries upstream's releases.
    "HYDRA_UPDATE_RELEASES_FEED",
    // fork: where the updater's health reports go; empty = not sent
    "HYDRA_UPDATE_HEALTH_URL",
];

/// fork: the feed when neither the environment nor `.env` names one (an
/// empty value still turns the updater off): the fork's GitHub releases.
const DEFAULT_FEED: (&str, &str) = (
    "HYDRA_UPDATE_FEED_URL",
    "https://github.com/GameOneDev/hydra/releases/latest/download",
);

fn main() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (key, default) = DEFAULT_FEED;
    let dotenv = std::fs::read_to_string(manifest.join("../../.env")).unwrap_or_default();
    let in_dotenv = dotenv
        .lines()
        .any(|line| line.split_once('=').is_some_and(|(k, _)| k.trim() == key));
    if std::env::var_os(key).is_none() && !in_dotenv {
        // SAFETY: the build script is single-threaded
        unsafe { std::env::set_var(key, default) };
    }
    emit_build_env(manifest, KEYS);
}
