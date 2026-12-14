//! The self-hosted server URL: one rule for what the settings page accepts
//! and what the router sends requests to (v4: `src/shared/self-hosted-url.ts`).

use serde_json::Value;

use super::URL_PREFERENCE;

/// Trimmed, without trailing slashes; blank is `None` ("no server").
pub fn normalize(url: &str) -> Option<String> {
    let normalized = url.trim().trim_end_matches('/');
    (!normalized.is_empty()).then(|| normalized.to_string())
}

/// Something a request can be sent to: an http(s) URL with a host.
pub fn is_valid(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
    })
}

/// The configured server from the `userPreferences` value, normalized. A value
/// that isn't a usable URL (an old or hand-edited one) counts as none.
pub fn from_preferences(preferences: &Value) -> Option<String> {
    let url = normalize(preferences.get(URL_PREFERENCE)?.as_str()?)?;
    if is_valid(&url) {
        Some(url)
    } else {
        log::error!(target: "self-hosted", "ignoring a self-hosted server URL that isn't http(s)");
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trims_and_drops_trailing_slashes() {
        assert_eq!(
            normalize("  https://cloud.example.com//  ").as_deref(),
            Some("https://cloud.example.com")
        );
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize("/"), None);
    }

    #[test]
    fn only_http_urls_are_valid() {
        assert!(is_valid("http://192.168.1.2:8080"));
        assert!(is_valid("https://cloud.example.com/base"));
        assert!(!is_valid("ftp://cloud.example.com"));
        assert!(!is_valid("cloud.example.com"));
        assert!(!is_valid("javascript:alert(1)"));
    }

    #[test]
    fn reads_the_v4_preference() {
        let prefs = json!({ "selfHostedCloudUrl": "https://cloud.example.com/" });
        assert_eq!(
            from_preferences(&prefs).as_deref(),
            Some("https://cloud.example.com")
        );
        assert_eq!(
            from_preferences(&json!({ "selfHostedCloudUrl": "file:///x" })),
            None
        );
        assert_eq!(
            from_preferences(&json!({ "selfHostedCloudUrl": null })),
            None
        );
        assert_eq!(from_preferences(&json!({})), None);
    }
}
