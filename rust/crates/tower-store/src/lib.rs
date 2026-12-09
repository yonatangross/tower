//! tower-store: the support directory on disk.
//!
//! Ported semantics from Core.swift's `Store`:
//! - `accounts.json` is a map of storeKey -> AccountSnapshot.
//! - Decode is row by row: one row a newer build cannot read must never empty the store.
//! - Writes are atomic: write a temp sibling, then rename over the target.
//! - The quota mirror (`$CLAUDE_CONFIG_DIR/quota-cache.json`) is byte-identical to
//!   `accounts.json`; it is the file the hooks read.
//! - Demo mode: `TOWER_DEMO=1` plus `TOWER_SUPPORT_DIR` redirects everything and the
//!   store must never touch the real directory.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tower_core::AccountSnapshot;
use tower_core::{account_emails, join_profiles, parse_local_state_rows, ChromeProfileHint};

pub const ACCOUNTS_FILE: &str = "accounts.json";
pub const KNOWN_ACCOUNTS_FILE: &str = "known-accounts.json";
pub const RETIRED_ACCOUNTS_FILE: &str = "retired-accounts.json";
pub const ACTIVE_SEAT_FILE: &str = "active-seat.json";
pub const NICKNAMES_FILE: &str = "nicknames.json";
pub const DEMO_CREDENTIAL_FILE: &str = "demo-credential.json";
pub const QUOTA_MIRROR_FILE: &str = "quota-cache.json";

/// The active login's email as last proven by a profile fetch, with when.
/// `~/.claude.json`'s oauthAccount is only a hint: every session rewrites it, so
/// reading it back cannot tell you who is actually logged in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VerifiedActiveSeat {
    pub email: String,
    #[serde(rename = "verifiedAt")]
    pub verified_at: f64,
    /// SHA-256 of the access token the verification was taken from.
    #[serde(default, rename = "tokenDigest")]
    pub token_digest: String,
}

impl VerifiedActiveSeat {
    /// A verification older than one OAuth token lifetime cannot describe the
    /// credential the CLI holds now.
    pub const MAX_AGE: f64 = 12.0 * 3600.0;
}

#[derive(Debug, Clone)]
pub struct SupportDir {
    pub root: PathBuf,
    pub demo: bool,
}

/// `expandingTildeInPath` for the override: `~/x` becomes `$HOME/x`, anything
/// else passes through. Only the leading tilde is special.
fn expand_tilde(path: &str, home: Option<&str>) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home {
            return format!("{home}/{rest}");
        }
    }
    if path == "~" {
        if let Some(home) = home {
            return home.to_string();
        }
    }
    path.to_string()
}

impl SupportDir {
    /// Resolve the support directory. Demo mode wins only when both variables are set
    /// and the directory exists; a misconfigured demo must fail closed, never fall
    /// through to the real store.
    pub fn resolve(getenv: impl Fn(&str) -> Option<String>) -> IoResult<SupportDir> {
        let demo = getenv("TOWER_DEMO").as_deref() == Some("1");
        if demo {
            let dir = getenv("TOWER_SUPPORT_DIR").ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "TOWER_DEMO=1 needs TOWER_SUPPORT_DIR pointing at a demo store",
                )
            })?;
            let root = PathBuf::from(dir);
            let canon = root.canonicalize().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "TOWER_SUPPORT_DIR does not resolve to a demo store",
                )
            })?;
            // A root-level or filesystem-root path is never a demo store.
            if canon.parent().is_none() || canon == Path::new("/") {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "TOWER_SUPPORT_DIR must be a dedicated demo directory",
                ));
            }
            return Ok(SupportDir { root: canon, demo: true });
        }
        // `~/Library/Application Support/Tower`, or `TOWER_SUPPORT_DIR` when
        // set. The override exists for the MCP integration test, which runs
        // the real binary against a throwaway store, and it applies with demo
        // mode OFF too: rotate must plan from the configured roster, since
        // demo mode is no workaround (it hides Chrome profiles on purpose).
        if let Some(override_dir) = getenv("TOWER_SUPPORT_DIR").filter(|d| !d.is_empty()) {
            let home = getenv("HOME");
            return Ok(SupportDir {
                root: PathBuf::from(expand_tilde(&override_dir, home.as_deref())),
                demo: false,
            });
        }
        let home = getenv("HOME").ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "HOME is not set")
        })?;
        Ok(SupportDir {
            root: PathBuf::from(home).join("Library/Application Support/Tower"),
            demo: false,
        })
    }

    pub fn accounts_path(&self) -> PathBuf {
        self.root.join(ACCOUNTS_FILE)
    }
}

type IoResult<T> = Result<T, io::Error>;

/// What a load found, including the rows it had to drop.
#[derive(Debug, Default)]
pub struct LoadOutcome {
    pub accounts: HashMap<String, AccountSnapshot>,
    /// Keys whose row failed to decode, with the error text. Surfaced, never silent:
    /// a dropped row is exactly how an empty store bug starts.
    pub dropped: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct Store {
    pub dir: SupportDir,
}

impl Store {
    pub fn new(dir: SupportDir) -> Self {
        Store { dir }
    }

    /// The operator switches with `/login` inside Claude Code and then signs in
    /// through the matching Chrome profile. Chrome's `Local State` carries the
    /// authoritative profile-directory to account-email mapping, and each
    /// profile's own `Preferences` says how many Google accounts are signed in.
    /// An account with no Chrome profile is genuinely harder to switch into, so
    /// the gate means something. A demo shows none.
    pub fn switch_profiles_by_email(&self) -> HashMap<String, ChromeProfileHint> {
        if self.dir.demo {
            return HashMap::new();
        }
        let home = match std::env::var("HOME") {
            Ok(h) => h,
            Err(_) => return HashMap::new(),
        };
        let chrome = Path::new(&home).join("Library/Application Support/Google/Chrome");
        let Ok(local_state) = fs::read(chrome.join("Local State")) else {
            return HashMap::new();
        };
        let rows = parse_local_state_rows(&local_state);
        // Preferences is read per directory inside the join, so a seat signed
        // in only as a secondary Google account is still mapped, with its own
        // chooser row. An unreadable Preferences yields the quiet fallback:
        // primary only, no chooser annotation.
        join_profiles(&rows, |dir| {
            fs::read(chrome.join(dir).join("Preferences"))
                .map(|bytes| account_emails(&bytes))
                .unwrap_or_default()
        })
    }

    /// Load every row, decoding row by row so one unknown shape cannot empty the store.
    pub fn load(&self) -> IoResult<LoadOutcome> {
        let path = self.dir.accounts_path();
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadOutcome::default())
            }
            Err(e) => return Err(e),
        };
        let raw: HashMap<String, serde_json::Value> = serde_json::from_slice(&data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        let mut outcome = LoadOutcome::default();
        for (key, value) in raw {
            match serde_json::from_value::<AccountSnapshot>(value) {
                Ok(row) => {
                    outcome.accounts.insert(key, row);
                }
                Err(e) => outcome.dropped.push((key, e.to_string())),
            }
        }
        Ok(outcome)
    }

    /// Write the store atomically: temp sibling, then rename. A crash between the two
    /// leaves either the old file or the new one, never a truncated one. Also records
    /// pace samples for captures that are new since the last save; a failed sample
    /// write loses a pace sample, never the save itself.
    pub fn save(&self, accounts: &HashMap<String, AccountSnapshot>) -> IoResult<()> {
        let path = self.dir.accounts_path();
        let data = serde_json::to_vec_pretty(accounts)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        atomic_write(&path, &data)?;
        self.record_pace(accounts, tower_core::snapshot::apple_now());
        Ok(())
    }

    fn pace_path(&self) -> PathBuf {
        self.dir.root.join("pace.json")
    }

    /// Every seat's recent captures, keyed by store id. On disk the timestamps
    /// are unix seconds (Swift's secondsSince1970 strategy); in memory the whole
    /// workspace speaks Apple epoch, so the boundary converts.
    pub fn pace_samples(&self) -> HashMap<String, Vec<tower_core::pace::PaceSample>> {
        let data = match fs::read(self.pace_path()) {
            Ok(d) => d,
            Err(_) => return HashMap::new(),
        };
        let raw: HashMap<String, Vec<tower_core::pace::PaceSample>> =
            serde_json::from_slice(&data).unwrap_or_default();
        raw.into_iter()
            .map(|(k, rows)| {
                (
                    k,
                    rows.into_iter()
                        .map(|mut s| {
                            s.at -= tower_core::APPLE_EPOCH_OFFSET;
                            s.five_hour_resets_at = s.five_hour_resets_at.map(|r| r - tower_core::APPLE_EPOCH_OFFSET);
                            s.weekly_resets_at = s.weekly_resets_at.map(|r| r - tower_core::APPLE_EPOCH_OFFSET);
                            s
                        })
                        .collect(),
                )
            })
            .collect()
    }

    /// One sample per new capturedAt, never a repeat; samples past KEEP are dropped.
    fn record_pace(&self, accounts: &HashMap<String, AccountSnapshot>, now: tower_core::AppleTime) {
        use tower_core::pace::{PaceSample, KEEP, MAX_SAMPLES};
        use tower_core::Provider;
        let mut log = self.pace_samples();
        let mut changed = false;
        for (id, a) in accounts {
            if a.kind() != Provider::Claude {
                continue;
            }
            let Some(at) = a.captured_at else { continue };
            let rows = log.entry(id.clone()).or_default();
            if rows.last().map(|s| s.at >= at).unwrap_or(false) {
                continue;
            }
            rows.push(PaceSample {
                at,
                five_hour: a.five_hour_pct,
                weekly: a.weekly_pct,
                five_hour_resets_at: a.five_hour_resets_at,
                weekly_resets_at: a.weekly_resets_at,
            });
            let kept: Vec<PaceSample> = rows
                .iter()
                .filter(|s| now - s.at <= KEEP)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .take(MAX_SAMPLES)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            *rows = kept;
            changed = true;
        }
        if !changed {
            return;
        }
        // Back to unix seconds for the on-disk shape the Swift app reads.
        let out: HashMap<String, Vec<PaceSample>> = log
            .into_iter()
            .map(|(k, rows)| {
                (
                    k,
                    rows.into_iter()
                        .map(|mut s| {
                            s.at += tower_core::APPLE_EPOCH_OFFSET;
                            s.five_hour_resets_at = s.five_hour_resets_at.map(|r| r + tower_core::APPLE_EPOCH_OFFSET);
                            s.weekly_resets_at = s.weekly_resets_at.map(|r| r + tower_core::APPLE_EPOCH_OFFSET);
                            s
                        })
                        .collect(),
                )
            })
            .collect();
        if let Ok(data) = serde_json::to_vec(&out) {
            let _ = atomic_write(&self.pace_path(), &data);
        }
    }

    /// The mirror is byte-identical to accounts.json; it is what the hooks read.
    pub fn write_mirror(&self, mirror_path: &Path) -> IoResult<()> {
        let data = fs::read(self.dir.accounts_path())?;
        atomic_write(mirror_path, &data)
    }

    pub fn load_active_seat(&self) -> Option<VerifiedActiveSeat> {
        let data = fs::read(self.dir.root.join(ACTIVE_SEAT_FILE)).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn known_accounts(&self) -> Vec<String> {
        fs::read(self.dir.root.join(KNOWN_ACCOUNTS_FILE))
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }
}

pub fn atomic_write(path: &Path, data: &[u8]) -> IoResult<()> {
    let tmp = path.with_extension(format!(
        "tmp-{}",
        std::process::id()
    ));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/demo-store")
    }

    #[test]
    fn loads_the_demo_store_rows() {
        let dir = SupportDir {
            root: demo_dir(),
            demo: true,
        };
        let store = Store::new(dir);
        let outcome = store.load().expect("demo store decodes");
        assert!(outcome.dropped.is_empty(), "demo rows must all decode: {:?}", outcome.dropped);
        assert!(outcome.accounts.contains_key("work@example.com"));
        assert!(outcome.accounts.contains_key("codex:work@example.com"));
        assert!(outcome.accounts.contains_key("openrouter:openrouter@local"));
        let work = &outcome.accounts["work@example.com"];
        assert_eq!(work.nickname, "work");
        assert_eq!(work.five_hour_pct, Some(22.0));
        assert_eq!(work.weekly_pct, Some(41.0));
    }

    #[test]
    fn one_bad_row_does_not_empty_the_store() {
        let tmp = std::env::temp_dir().join(format!("tower-store-test-{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let mut doc = serde_json::json!({
            "good@example.com": {
                "email": "good@example.com", "nickname": "good", "plan": "max",
                "fiveHourPct": 10, "weeklyPct": 20, "capturedAt": 100.0,
                "notified": {}, "scoped": []
            },
            "bad@example.com": {"email": 42, "unexpected": "shape"}
        });
        fs::write(tmp.join(ACCOUNTS_FILE), serde_json::to_vec(&doc).unwrap()).unwrap();
        let store = Store::new(SupportDir { root: tmp.clone(), demo: true });
        let outcome = store.load().unwrap();
        assert_eq!(outcome.accounts.len(), 1);
        assert_eq!(outcome.dropped.len(), 1);
        assert!(outcome.accounts.contains_key("good@example.com"));
        doc.as_object_mut().unwrap().clear();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn save_records_pace_samples_in_apple_epoch_memory() {
        let tmp = std::env::temp_dir().join(format!("tower-store-pace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let src = Store::new(SupportDir { root: demo_dir(), demo: true });
        let outcome = src.load().unwrap();
        // The fixture was written once, so its captures age out of KEEP as
        // wall time passes and record_pace drops every sample: the test must
        // shift the timestamps forward exactly as the MCP harness does, or
        // it passes on the day the fixture was generated and never again.
        let newest = outcome
            .accounts
            .values()
            .filter_map(|a| a.captured_at)
            .fold(None::<f64>, |acc, t| Some(acc.map_or(t, |m: f64| m.max(t))))
            .unwrap_or(0.0);
        let shift = tower_core::snapshot::apple_now() - 120.0 - newest;
        let mut shifted = outcome.accounts.clone();
        for a in shifted.values_mut() {
            if let Some(t) = a.captured_at {
                a.captured_at = Some(t + shift);
            }
        }
        let dst = Store::new(SupportDir { root: tmp.clone(), demo: true });
        dst.save(&shifted).unwrap();
        let samples = dst.pace_samples();
        assert!(!samples.is_empty(), "claude captures record samples");
        let work = samples.get("work@example.com").expect("work samples");
        let sample = work.last().unwrap();
        // In memory the timestamps are Apple epoch; the fixture captures predate
        // now by construction, and a unix-epoch value would be ~31 years larger.
        assert!(sample.at < 1_000_000_000.0, "apple epoch in memory: {}", sample.at);
        // A repeated save of the same captures never duplicates a sample.
        let count = work.len();
        dst.save(&outcome.accounts).unwrap();
        assert_eq!(dst.pace_samples()["work@example.com"].len(), count);
        // On disk the encoding is unix seconds, matching the Swift writer.
        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(tmp.join("pace.json")).unwrap()).unwrap();
        let disk_at = raw["work@example.com"][0]["at"].as_f64().unwrap();
        assert!(disk_at > 1_000_000_000.0, "unix epoch on disk: {disk_at}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn save_is_a_valid_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("tower-store-save-{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let src = Store::new(SupportDir { root: demo_dir(), demo: true });
        let outcome = src.load().unwrap();
        // The fixture was written once, so its captures age out of KEEP as
        // wall time passes and record_pace drops every sample: the test must
        // shift the timestamps forward exactly as the MCP harness does, or
        // it passes on the day the fixture was generated and never again.
        let newest = outcome
            .accounts
            .values()
            .filter_map(|a| a.captured_at)
            .fold(None::<f64>, |acc, t| Some(acc.map_or(t, |m: f64| m.max(t))))
            .unwrap_or(0.0);
        let shift = tower_core::snapshot::apple_now() - 120.0 - newest;
        let mut shifted = outcome.accounts.clone();
        for a in shifted.values_mut() {
            if let Some(t) = a.captured_at {
                a.captured_at = Some(t + shift);
            }
        }
        let dst = Store::new(SupportDir { root: tmp.clone(), demo: true });
        dst.save(&shifted).unwrap();
        let reread = dst.load().unwrap();
        assert_eq!(reread.accounts.len(), outcome.accounts.len());
        assert!(reread.dropped.is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn demo_resolution_fails_closed_without_support_dir() {
        let result = SupportDir::resolve(|k| if k == "TOWER_DEMO" { Some("1".into()) } else { None });
        assert!(result.is_err());
    }

    #[test]
    fn non_demo_honors_support_dir_override() {
        let result = SupportDir::resolve(|k| {
            match k {
                "TOWER_SUPPORT_DIR" => Some("/tmp/tower-alt-store".into()),
                "HOME" => Some("/home/x".into()),
                _ => None,
            }
        })
        .expect("resolves");
        assert!(!result.demo);
        assert_eq!(result.root, PathBuf::from("/tmp/tower-alt-store"));
    }

    #[test]
    fn non_demo_override_expands_tilde() {
        let result = SupportDir::resolve(|k| {
            match k {
                "TOWER_SUPPORT_DIR" => Some("~/alt".into()),
                "HOME" => Some("/home/x".into()),
                _ => None,
            }
        })
        .expect("resolves");
        assert_eq!(result.root, PathBuf::from("/home/x/alt"));
    }

    #[test]
    fn non_demo_empty_override_falls_back_to_default() {
        let result = SupportDir::resolve(|k| {
            match k {
                "TOWER_SUPPORT_DIR" => Some("".into()),
                "HOME" => Some("/home/x".into()),
                _ => None,
            }
        })
        .expect("resolves");
        assert_eq!(
            result.root,
            PathBuf::from("/home/x").join("Library/Application Support/Tower")
        );
    }
}
