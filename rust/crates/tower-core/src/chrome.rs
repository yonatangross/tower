//! What the operator can select in Chrome, plus the account chooser row when
//! that profile has multiple Google accounts. These are separate facts: joining
//! them into one display string made the CLI quote an impossible Chrome profile
//! name.

use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeProfileHint {
    pub display_name: String,
    pub chooser_email: Option<String>,
}

impl ChromeProfileHint {
    pub fn label(&self) -> String {
        match &self.chooser_email {
            Some(email) => format!("{} → {}", self.display_name, email),
            None => self.display_name.clone(),
        }
    }
}

/// Chrome's `Local State` carries the authoritative profile-directory to
/// account-email mapping. Pure parse, testable on fixture bytes: the caller
/// decides where the file lives and whether demo mode hides it entirely.
///
/// `chooser_emails`: profile directory -> every Google account signed into that
/// profile's browser session, when the profile has several. Local State records
/// the PRIMARY account in user_name; the chooser row is the failure-preventing
/// detail because every entry in Google's chooser can read the same display
/// name.
pub fn parse_local_state(bytes: &[u8]) -> HashMap<String, (String, ChromeProfileHint)> {
    let mut by_email: HashMap<String, (String, ChromeProfileHint)> = HashMap::new();
    let mut dir_for_email: HashMap<String, String> = HashMap::new();

    let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
        return by_email;
    };
    let Some(cache) = root
        .get("profile")
        .and_then(|p| p.get("info_cache"))
        .and_then(|c| c.as_object())
    else {
        return by_email;
    };

    // Deterministic order: sort directories so the prefer-lowest rule below is
    // stable regardless of JSON object order.
    let mut entries: Vec<(&String, &Value)> = cache.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));

    for (dir, info) in entries {
        let Some(email) = info.get("user_name").and_then(|u| u.as_str()) else {
            continue;
        };
        if email.is_empty() {
            continue;
        }
        // Two profiles can hold the SAME account. Prefer "Default" when it is
        // one of them, otherwise keep the lowest-numbered directory, so the
        // hint is stable across refreshes rather than flipping with order.
        if let Some(existing) = dir_for_email.get(email) {
            if existing == "Default" {
                continue;
            }
            if dir != "Default" && existing.as_str() < dir.as_str() {
                continue;
            }
        }
        dir_for_email.insert(email.to_string(), dir.clone());

        // The DISPLAY NAME, not the directory. "Profile 10" is Chrome's on-disk
        // folder and appears nowhere in its UI; the profile switcher shows the
        // name the operator gave it. Falls back to the directory only when a
        // profile has no name at all.
        let shown = info
            .get("name")
            .and_then(|n| n.as_str())
            .filter(|n| !n.is_empty());
        let display_name = shown.unwrap_or(dir.as_str()).to_string();

        by_email.insert(
            email.to_string(),
            (
                dir.clone(),
                ChromeProfileHint {
                    display_name,
                    chooser_email: None,
                },
            ),
        );
    }
    by_email
}

/// How many Google accounts are signed into one Chrome profile's browser
/// session, read from that profile's own `Preferences` because Local State only
/// carries the primary. Returns 1 on any read failure: the fallback must be the
/// QUIET answer, since guessing "several" would append an email to every row on
/// a transient read error.
pub fn signed_in_count(prefs_bytes: &[u8]) -> usize {
    let Ok(root) = serde_json::from_slice::<Value>(prefs_bytes) else {
        return 1;
    };
    let Some(accounts) = root.get("account_info").and_then(|a| a.as_array()) else {
        return 1;
    };
    let count = accounts
        .iter()
        .filter(|a| a.get("email").and_then(|e| e.as_str()).is_some())
        .count();
    count.max(1)
}

/// Join the two facts: the hint for a profile gains its chooser email only when
/// that profile will actually raise Google's account chooser. Single-account
/// profiles stay uncluttered.
pub fn with_chooser(mut hint: ChromeProfileHint, email: &str, signed_in: usize) -> ChromeProfileHint {
    if signed_in > 1 {
        hint.chooser_email = Some(email.to_string());
    }
    hint
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL_STATE: &str = r#"{
        "profile": {
            "info_cache": {
                "Default": {"user_name": "work@example.com", "name": "WORK"},
                "Profile 3": {"user_name": "side@example.com", "name": ""},
                "Profile 2": {"user_name": "work@example.com", "name": "DUPLICATE"},
                "Profile 7": {"user_name": "", "name": "EMPTY"},
                "Profile 9": {"name": "NOEMAIL"}
            }
        }
    }"#;

    #[test]
    fn maps_emails_to_display_names() {
        let map = parse_local_state(LOCAL_STATE.as_bytes());
        assert_eq!(map["work@example.com"].1.display_name, "WORK");
        // Duplicate account prefers Default over Profile 2.
        // Empty-name profile falls back to the directory.
        assert_eq!(map["side@example.com"].1.display_name, "Profile 3");
        assert_eq!(map["side@example.com"].0, "Profile 3");
        // Empty user_name and missing user_name are skipped.
        assert!(!map.contains_key(""));
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn garbage_yields_empty() {
        assert!(parse_local_state(b"not json").is_empty());
        assert!(parse_local_state(b"{}").is_empty());
    }

    #[test]
    fn label_joins_profile_and_chooser_row() {
        let hint = ChromeProfileHint {
            display_name: "WORK".to_string(),
            chooser_email: Some("work@example.com".to_string()),
        };
        assert_eq!(hint.label(), "WORK → work@example.com");
        let solo = ChromeProfileHint {
            display_name: "WORK".to_string(),
            chooser_email: None,
        };
        assert_eq!(solo.label(), "WORK");
    }
}
