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

/// One Chrome profile directory's primary account and display name, straight
/// from Local State. Discovery stays keyed by directory until Preferences has
/// been read: a seat signed in only as a SECONDARY account is still switchable,
/// and keying by the primary would lose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRow {
    pub dir: String,
    pub primary_email: String,
    pub display_name: String,
}

/// Chrome's `Local State` carries the authoritative profile-directory to
/// primary-account mapping. Pure parse, testable on fixture bytes: the caller
/// decides where files live and whether demo mode hides them entirely.
pub fn parse_local_state_rows(bytes: &[u8]) -> Vec<ProfileRow> {
    let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let Some(cache) = root
        .get("profile")
        .and_then(|p| p.get("info_cache"))
        .and_then(|c| c.as_object())
    else {
        return Vec::new();
    };

    let mut rows = Vec::new();
    for (dir, info) in cache {
        let Some(email) = info.get("user_name").and_then(|u| u.as_str()) else {
            continue;
        };
        if email.is_empty() {
            continue;
        }
        // The DISPLAY NAME, not the directory. "Profile 10" is Chrome's on-disk
        // folder and appears nowhere in its UI; the profile switcher shows the
        // name the operator gave it. Falls back to the directory only when a
        // profile has no name at all.
        let shown = info
            .get("name")
            .and_then(|n| n.as_str())
            .filter(|n| !n.is_empty());
        rows.push(ProfileRow {
            dir: dir.clone(),
            primary_email: email.to_string(),
            display_name: shown.unwrap_or(dir.as_str()).to_string(),
        });
    }
    rows
}

/// Every Google account signed into one Chrome profile's browser session, read
/// from that profile's own `Preferences` because Local State only carries the
/// primary. Empty on any read failure: the caller unions the primary in, and
/// the fallback must be the QUIET answer, since guessing "several" would append
/// an email to every row on a transient read error.
pub fn account_emails(prefs_bytes: &[u8]) -> Vec<String> {
    let Ok(root) = serde_json::from_slice::<Value>(prefs_bytes) else {
        return Vec::new();
    };
    let Some(accounts) = root.get("account_info").and_then(|a| a.as_array()) else {
        return Vec::new();
    };
    accounts
        .iter()
        .filter_map(|a| a.get("email").and_then(|e| e.as_str()))
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect()
}

/// The duplicate-profile ordering: "Default" first, then numeric `Profile N`
/// suffixes compared as NUMBERS - "Profile 2" beats "Profile 10", which a
/// string comparison gets backwards - then anything else alphabetically as a
/// deterministic fallback.
fn dir_rank(dir: &str) -> (u8, u64, String) {
    if dir == "Default" {
        return (0, 0, String::new());
    }
    if let Some(rest) = dir.strip_prefix("Profile ") {
        if let Ok(n) = rest.parse::<u64>() {
            return (1, n, String::new());
        }
    }
    (2, 0, dir.to_string())
}

/// Join Local State rows with each profile's signed-in accounts into one hint
/// per account email. `accounts_in_dir` answers the emails a profile's
/// Preferences lists; the primary is always included even when Preferences is
/// unreadable.
///
/// A seat that is signed in ONLY as a secondary account still gets a hint: the
/// profile name says where to click, and the chooser email says which row,
/// because every entry in Google's chooser can read the same display name. The
/// chooser email is set per account whenever its profile holds more than one.
///
/// Two profiles can hold the SAME account. Prefer "Default" when it is one of
/// them, otherwise the lowest-numbered directory, so the hint is stable across
/// refreshes rather than flipping with order.
pub fn join_profiles(
    rows: &[ProfileRow],
    accounts_in_dir: impl Fn(&str) -> Vec<String>,
) -> HashMap<String, ChromeProfileHint> {
    // email -> (best rank, hint)
    let mut best: HashMap<String, ((u8, u64, String), ChromeProfileHint)> = HashMap::new();
    for row in rows {
        let mut emails = account_dedupe(std::iter::once(row.primary_email.clone()).chain(
            accounts_in_dir(&row.dir),
        ));
        if emails.is_empty() {
            emails.push(row.primary_email.clone());
        }
        let multi = emails.len() > 1;
        for email in emails {
            let hint = ChromeProfileHint {
                display_name: row.display_name.clone(),
                chooser_email: if multi { Some(email.clone()) } else { None },
            };
            let rank = dir_rank(&row.dir);
            let better = match best.get(&email) {
                None => true,
                Some((existing, _)) => rank < *existing,
            };
            if better {
                best.insert(email, (rank, hint));
            }
        }
    }
    best.into_iter().map(|(e, (_, h))| (e, h)).collect()
}

fn account_dedupe(iter: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = Vec::new();
    for email in iter {
        if !seen.contains(&email) {
            seen.push(email);
        }
    }
    seen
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

    fn rows() -> Vec<ProfileRow> {
        parse_local_state_rows(LOCAL_STATE.as_bytes())
    }

    #[test]
    fn parses_rows_with_display_names() {
        let rows = rows();
        assert_eq!(rows.len(), 3);
        let work = rows.iter().find(|r| r.primary_email == "work@example.com" && r.dir == "Default").unwrap();
        assert_eq!(work.display_name, "WORK");
        let side = rows.iter().find(|r| r.primary_email == "side@example.com").unwrap();
        assert_eq!(side.display_name, "Profile 3");
    }

    #[test]
    fn garbage_yields_empty() {
        assert!(parse_local_state_rows(b"not json").is_empty());
        assert!(parse_local_state_rows(b"{}").is_empty());
    }

    #[test]
    fn default_wins_over_numbered_duplicate() {
        let map = join_profiles(&rows(), |_| Vec::new());
        assert_eq!(map["work@example.com"].display_name, "WORK");
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn profile_2_beats_profile_10_numerically() {
        let rows = vec![
            ProfileRow {
                dir: "Profile 10".to_string(),
                primary_email: "work@example.com".to_string(),
                display_name: "TEST".to_string(),
            },
            ProfileRow {
                dir: "Profile 2".to_string(),
                primary_email: "work@example.com".to_string(),
                display_name: "WORK".to_string(),
            },
        ];
        let map = join_profiles(&rows, |_| Vec::new());
        assert_eq!(
            map["work@example.com"].display_name, "WORK",
            "the lowest-numbered profile wins, not the alphabetically first"
        );
    }

    #[test]
    fn secondary_account_is_mapped_with_chooser_row() {
        let rows = vec![ProfileRow {
            dir: "Default".to_string(),
            primary_email: "owner@example.com".to_string(),
            display_name: "WORK".to_string(),
        }];
        let prefs = vec![
            "owner@example.com".to_string(),
            "claude@example.com".to_string(),
        ];
        let map = join_profiles(&rows, |_| prefs.clone());
        assert_eq!(map.len(), 2);
        let secondary = &map["claude@example.com"];
        assert_eq!(secondary.display_name, "WORK");
        assert_eq!(
            secondary.chooser_email.as_deref(),
            Some("claude@example.com"),
            "the chooser row is what the operator must click"
        );
        // The primary gets its own chooser row too: both are in the chooser.
        assert_eq!(
            map["owner@example.com"].chooser_email.as_deref(),
            Some("owner@example.com")
        );
    }

    #[test]
    fn single_account_profile_stays_uncluttered() {
        let rows = vec![ProfileRow {
            dir: "Default".to_string(),
            primary_email: "owner@example.com".to_string(),
            display_name: "WORK".to_string(),
        }];
        let map = join_profiles(&rows, |_| vec!["owner@example.com".to_string()]);
        assert_eq!(map["owner@example.com"].chooser_email, None);
    }

    #[test]
    fn unreadable_preferences_falls_back_to_primary_quietly() {
        let rows = vec![ProfileRow {
            dir: "Default".to_string(),
            primary_email: "owner@example.com".to_string(),
            display_name: "WORK".to_string(),
        }];
        let map = join_profiles(&rows, |_| Vec::new());
        assert_eq!(map.len(), 1);
        assert_eq!(map["owner@example.com"].chooser_email, None);
    }

    #[test]
    fn account_emails_parse() {
        let prefs = br#"{"account_info": [{"email": "a@example.com"}, {"email": "b@example.com"}, {"noemail": true}]}"#;
        assert_eq!(
            account_emails(prefs),
            vec!["a@example.com".to_string(), "b@example.com".to_string()]
        );
        assert!(account_emails(b"garbage").is_empty());
        assert!(account_emails(b"{}").is_empty());
    }

    #[test]
    fn label_joins_profile_and_chooser_row() {
        let hint = ChromeProfileHint {
            display_name: "WORK".to_string(),
            chooser_email: Some("work@example.com".to_string()),
        };
        assert_eq!(hint.label(), "WORK → work@example.com");
    }
}
