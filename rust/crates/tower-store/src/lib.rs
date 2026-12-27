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

pub mod resets;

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
/// The sidecar the Swift app also takes with flock(2) around a load-modify-save.
pub const ACCOUNTS_LOCK_FILE: &str = ".accounts.lock";
/// See `Store::set_retrust_unfinished`.
pub const RETRUST_UNFINISHED_FILE: &str = "retrust-unfinished";
/// Held while seat items are read, renewed and written back.
pub const SEATS_LOCK_FILE: &str = ".seat-keychain.lock";
/// Held for the life of the menu bar app.
pub const GUI_LOCK_FILE: &str = ".gui-instance-rs.lock";
/// The Swift app's own instance lock. Holding it too makes the two apps
/// exclude each other: both would poll and renew the same seats.
pub const SWIFT_GUI_LOCK_FILE: &str = ".gui-instance.lock";
/// Seats copied from the Swift app whose refresh token this app must not
/// spend yet: the Swift app still holds the same one, and a renewal here
/// would sign it out there.
pub const RENEWAL_HELD_FILE: &str = "renewal-held.json";
const READ_PAUSES_FILE: &str = "seat-read-pauses.json";
const LOGIN_PAUSES_FILE: &str = "login-read-pauses.json";

// Only failed writes need a fallback. Successful writes must remain visible
// across processes, especially when Re-trust runs in a different process.
static UNSAVED_PAUSES: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, Vec<u8>>>> =
    std::sync::LazyLock::new(Default::default);

// A damaged login file should neither drop known pauses nor stop other logins.
type LoginPauses = HashMap<String, Option<f64>>;
static LAST_LOGIN_PAUSES: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, LoginPauses>>> =
    std::sync::LazyLock::new(Default::default);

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
    /// The record's version and where the verification came from. The Swift app
    /// ignores a record without them, so a switch back would lose the seat.
    #[serde(default)]
    pub schema: i64,
    #[serde(default)]
    pub source: String,
}

impl VerifiedActiveSeat {
    pub const SCHEMA: i64 = 2;
    pub const PROFILE_SOURCE: &'static str = "profile";

    /// A record of a live profile fetch, the only source allowed to write one.
    pub fn from_profile(email: &str, token_digest: String, now: f64) -> Self {
        VerifiedActiveSeat {
            email: email.to_string(),
            verified_at: now,
            token_digest,
            schema: Self::SCHEMA,
            source: Self::PROFILE_SOURCE.to_string(),
        }
    }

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
            // Demo mode writes invented readings and skips the checks on real
            // seats, so the real store must never pass for a demo.
            let live = getenv("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/Tower"));
            if live.and_then(|l| l.canonicalize().ok()).is_some_and(|l| l == canon) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "TOWER_SUPPORT_DIR is this user's real store, not a demo store",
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

    /// Where the seat lock and the renewal hold live. They guard this user's
    /// keychain items, which are the same whatever `TOWER_SUPPORT_DIR` says, so
    /// every live process must meet at one place: the default folder, where the
    /// Swift app keeps its seat lock too. A demo keeps them to itself. None when
    /// there is no home to look in: then no seat work runs.
    fn seats_root(&self, getenv: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
        if self.demo {
            return Some(self.root.clone());
        }
        let home = getenv("HOME").filter(|h| !h.is_empty())?;
        Some(PathBuf::from(home).join("Library/Application Support/Tower"))
    }

    /// Where the hooks' copy of this store lives: `$CLAUDE_CONFIG_DIR` or
    /// `~/.claude` for the real store. A demo store, or any store named by
    /// `TOWER_SUPPORT_DIR`, keeps its copy beside itself: its rows must never
    /// reach the real hooks.
    pub fn mirror_path(&self, getenv: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
        let home = getenv("HOME").filter(|h| !h.is_empty());
        let real = home
            .as_ref()
            .map(|h| PathBuf::from(h).join("Library/Application Support/Tower"));
        if self.demo || real.as_ref() != Some(&self.root) {
            return Some(self.root.join(QUOTA_MIRROR_FILE));
        }
        let config = match getenv("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
            Some(dir) => PathBuf::from(expand_tilde(&dir, home.as_deref())),
            None => PathBuf::from(home?).join(".claude"),
        };
        Some(config.join(QUOTA_MIRROR_FILE))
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
    mirror: Option<PathBuf>,
    seats_root: Option<PathBuf>,
}

/// Held for one load-modify-save; the lock goes with the file handle.
pub struct StoreLock(#[allow(dead_code)] fs::File);

pub enum GuiClaim {
    Held(Vec<StoreLock>),
    /// Another menu bar Tower, Rust or Swift, holds its lock.
    Busy,
    /// No lock could be taken. Running anyway could put two apps on the same
    /// seats, so the caller does not start.
    Failed(String),
}

fn open_sidecar(path: &Path) -> IoResult<fs::File> {
    fs::File::options().create(true).truncate(false).write(true).open(path)
}

impl Store {
    /// A store that keeps to its own folder: no mirror, its own seat lock and
    /// hold. So a test can never write the real hooks' file or wait on real seats.
    pub fn new(dir: SupportDir) -> Self {
        let seats_root = Some(dir.root.clone());
        Store { dir, mirror: None, seats_root }
    }

    /// The store the binary runs on: every save also writes the hooks' mirror.
    pub fn live(dir: SupportDir) -> Self {
        Self::live_in(dir, |k| std::env::var(k).ok())
    }

    fn live_in(dir: SupportDir, getenv: impl Fn(&str) -> Option<String>) -> Self {
        let mirror = dir.mirror_path(&getenv);
        let seats_root = dir.seats_root(&getenv);
        Store { dir, mirror, seats_root }
    }

    fn seats_file(&self, name: &str) -> IoResult<PathBuf> {
        let root = self
            .seats_root
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set, so the seat lock has no place"))?;
        fs::create_dir_all(root)?;
        Ok(root.join(name))
    }

    /// The app, the CLI and the MCP server are separate processes, so only a
    /// file lock serializes them. Take it just before `load` and keep it until
    /// `save` returned; never across the network, and never twice in one
    /// thread (flock is not re-entrant). No lock means proceed: a write must
    /// not be dropped because a sidecar could not be opened.
    pub fn lock(&self) -> Option<StoreLock> {
        let file = self.sidecar(ACCOUNTS_LOCK_FILE)?;
        file.lock().ok()?;
        Some(StoreLock(file))
    }

    /// The seat items' own lock. Unlike `lock` it may be held across a token
    /// renewal, so take it first and never while holding the store lock. There
    /// is no going on without it: a seat read, copy or renewal outside it can
    /// spend a refresh token another process holds.
    pub fn lock_seats(&self) -> Result<StoreLock, String> {
        let path = self.seats_file(SEATS_LOCK_FILE).map_err(|e| format!("the seat lock would not open: {e}"))?;
        let file = open_sidecar(&path).map_err(|e| format!("the seat lock {} would not open: {e}", path.display()))?;
        file.lock().map_err(|e| format!("the seat lock {} would not lock: {e}", path.display()))?;
        Ok(StoreLock(file))
    }

    /// Claim the one menu bar instance: this app's lock and the Swift app's.
    pub fn claim_gui(&self) -> GuiClaim {
        let mut held = Vec::new();
        for name in [GUI_LOCK_FILE, SWIFT_GUI_LOCK_FILE] {
            let Some(file) = self.sidecar(name) else {
                return GuiClaim::Failed(format!("{name} would not open in {}", self.dir.root.display()));
            };
            match file.try_lock() {
                Ok(()) => held.push(StoreLock(file)),
                Err(fs::TryLockError::WouldBlock) => return GuiClaim::Busy,
                Err(fs::TryLockError::Error(e)) => return GuiClaim::Failed(format!("{name}: {e}")),
            }
        }
        GuiClaim::Held(held)
    }

    /// Stored alongside the seat lock so the app, CLI and MCP observe the
    /// same refusals, even with different support directories. Keys are item
    /// fingerprints. No login, payload or token is written to this file.
    fn load_pauses<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<HashMap<String, T>, String> {
        let path = self.seats_file(name).map_err(|e| e.to_string())?;
        let memory = UNSAVED_PAUSES.lock().unwrap_or_else(|e| e.into_inner());
        let data = match memory.get(&path) {
            Some(data) => data.clone(),
            None => match fs::read(path) {
                Ok(data) => data,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
                Err(e) => return Err(format!("Cannot check the paused items: {e}")),
            },
        };
        serde_json::from_slice(&data)
            .map_err(|_| "Cannot read the paused items. Press Re-trust all in Tower.".into())
    }

    fn save_pauses<T: Serialize>(&self, name: &str, paused: &HashMap<String, T>) -> Result<(), String> {
        let path = self.seats_file(name).map_err(|e| e.to_string())?;
        let data = serde_json::to_vec(paused).map_err(|e| e.to_string())?;
        let result = if paused.is_empty() {
            self.remove_seats_file(name)
        } else {
            atomic_write(&path, &data).map_err(|e| format!("Cannot save the paused items: {e}"))
        };
        let mut memory = UNSAVED_PAUSES.lock().unwrap_or_else(|e| e.into_inner());
        if result.is_err() {
            memory.insert(path, data);
        } else {
            memory.remove(&path);
        }
        result
    }

    pub fn read_pauses(&self) -> Result<HashMap<String, i32>, String> {
        self.load_pauses(READ_PAUSES_FILE)
    }

    pub fn save_read_pauses(&self, paused: &HashMap<String, i32>) -> Result<(), String> {
        self.save_pauses(READ_PAUSES_FILE, paused)
    }

    // Kept separate so a damaged retained-seat file cannot stop the active login.
    pub fn login_pauses(&self) -> (LoginPauses, bool) {
        let Ok(path) = self.seats_file(LOGIN_PAUSES_FILE) else { return (HashMap::new(), false) };
        let read = self.load_pauses::<Option<f64>>(LOGIN_PAUSES_FILE);
        let mut memory = LAST_LOGIN_PAUSES.lock().unwrap_or_else(|e| e.into_inner());
        match read {
            Ok(pauses) => {
                memory.insert(path, pauses.clone());
                (pauses, true)
            }
            Err(_) => (memory.get(&path).cloned().unwrap_or_default(), false),
        }
    }

    pub fn remember_login_pauses(&self, paused: &LoginPauses) {
        if let Ok(path) = self.seats_file(LOGIN_PAUSES_FILE) {
            LAST_LOGIN_PAUSES.lock().unwrap_or_else(|e| e.into_inner()).insert(path, paused.clone());
        }
    }

    pub fn save_login_pauses(&self, paused: &LoginPauses) -> Result<(), String> {
        self.remember_login_pauses(paused);
        self.save_pauses(LOGIN_PAUSES_FILE, paused)
    }

    /// Seat accounts whose renewal waits for `release_renewals`. A file that
    /// is there but will not read is an error, never an empty hold: callers
    /// then hold every seat.
    pub fn held_renewals(&self) -> Result<Vec<String>, String> {
        let path = self.seats_file(RENEWAL_HELD_FILE).map_err(|e| e.to_string())?;
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(format!("{} did not read: {e}", path.display())),
        };
        serde_json::from_slice(&data).map_err(|e| format!("{} did not decode: {e}", path.display()))
    }

    /// Add seats to the hold. Kept until released, across restarts.
    pub fn hold_renewals(&self, accounts: &[String]) -> IoResult<()> {
        if accounts.is_empty() {
            return Ok(());
        }
        let mut held = self.held_renewals().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        for a in accounts {
            if !held.iter().any(|h| h.eq_ignore_ascii_case(a)) {
                held.push(a.clone());
            }
        }
        let data = serde_json::to_vec(&held)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        atomic_write(&self.seats_file(RENEWAL_HELD_FILE)?, &data)
    }

    /// The operator's word that the switch is final: this app renews every
    /// seat from now on. Returns how many seats were held. A hold that does not
    /// read stays: nobody knows which seats it was for.
    pub fn release_renewals(&self) -> Result<usize, String> {
        let count = self.held_renewals()?.len();
        self.remove_seats_file(RENEWAL_HELD_FILE)?;
        Ok(count)
    }

    /// Every seat item here is gone, so the hold names nothing, readable or not.
    pub fn forget_renewals(&self) -> Result<(), String> {
        self.remove_seats_file(RENEWAL_HELD_FILE)
    }

    /// Set from before Re-trust looks until it has copied every seat it should.
    /// While it is there, some copy here may be missing or older than the Swift
    /// app's own, so `switch-final` must not let this app renew them.
    pub fn set_retrust_unfinished(&self, unfinished: bool) -> Result<(), String> {
        if !unfinished {
            return self.remove_seats_file(RETRUST_UNFINISHED_FILE);
        }
        self.seats_file(RETRUST_UNFINISHED_FILE).and_then(|p| atomic_write(&p, b"")).map_err(|e| e.to_string())
    }

    pub fn retrust_unfinished(&self) -> Result<bool, String> {
        let path = self.seats_file(RETRUST_UNFINISHED_FILE).map_err(|e| e.to_string())?;
        path.try_exists().map_err(|e| format!("{} did not read: {e}", path.display()))
    }

    fn remove_seats_file(&self, name: &str) -> Result<(), String> {
        match self.seats_file(name).and_then(fs::remove_file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{name} could not be removed: {e}")),
            _ => Ok(()),
        }
    }

    fn sidecar(&self, name: &str) -> Option<fs::File> {
        open_sidecar(&self.dir.root.join(name)).ok()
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
        let now = tower_core::snapshot::apple_now();
        // Sorted, like the Swift writer, so an unchanged store is unchanged bytes.
        let rows: std::collections::BTreeMap<&String, AccountSnapshot> = accounts
            .iter()
            .map(|(k, a)| (k, tower_core::normalized_for_persistence(a, now)))
            .collect();
        let data = serde_json::to_vec_pretty(&rows)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        atomic_write(&path, &data)?;
        // The store is committed at this point. A mirror that will not write is
        // said out loud, not turned into a failed save.
        if let Some(mirror) = &self.mirror {
            if let Err(e) = atomic_write(mirror, &data) {
                eprintln!("tower: the quota mirror {} did not write: {e}", mirror.display());
            }
        }
        self.record_pace(accounts, now);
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

    /// Record the login a live profile fetch just proved. Never from a cache, a
    /// hint or `~/.claude.json`: those cannot say who is logged in.
    pub fn save_active_seat(&self, seat: &VerifiedActiveSeat) -> IoResult<()> {
        let data = serde_json::to_vec(seat)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        atomic_write(&self.dir.root.join(ACTIVE_SEAT_FILE), &data)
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

    /// Two live processes with two support folders still renew the same keychain
    /// items, so they must share one seat lock and one hold.
    #[test]
    fn live_stores_share_one_seat_lock_whatever_their_folder() {
        let home = std::env::temp_dir().join(format!("tower-seats-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("override")).unwrap();
        let getenv = |k: &str| (k == "HOME").then(|| home.to_string_lossy().into_owned());
        let default_root = home.join("Library/Application Support/Tower");
        let live = |root: PathBuf| Store::live_in(SupportDir { root, demo: false }, getenv);
        let (installed, overridden) = (live(default_root.clone()), live(home.join("override")));

        let held = overridden.lock_seats().unwrap();
        let other = fs::File::open(default_root.join(SEATS_LOCK_FILE)).unwrap();
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)), "two locks for one set of seats");
        drop(held);
        installed.hold_renewals(&["seat@example.com".to_string()]).unwrap();
        assert_eq!(overridden.held_renewals().unwrap(), ["seat@example.com"]);
        assert_eq!(overridden.release_renewals().unwrap(), 1);
        assert!(installed.held_renewals().unwrap().is_empty());

        // A demo keeps its own, and no home means no seat work at all.
        let demo = Store::live_in(SupportDir { root: home.join("override"), demo: true }, getenv);
        demo.hold_renewals(&["demo@example.com".to_string()]).unwrap();
        assert!(installed.held_renewals().unwrap().is_empty());
        let homeless = Store::live_in(SupportDir { root: home.join("override"), demo: false }, |_| None);
        assert!(homeless.lock_seats().is_err() && homeless.held_renewals().is_err());
        let _ = fs::remove_dir_all(&home);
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

    fn scratch(name: &str) -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("tower-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        tmp
    }

    #[test]
    fn every_save_writes_a_byte_identical_mirror() {
        let tmp = scratch("mirror");
        let rows = Store::new(SupportDir { root: demo_dir(), demo: true }).load().unwrap();
        let store = Store::live(SupportDir { root: tmp.clone(), demo: true });
        store.save(&rows.accounts).unwrap();
        let mirror = fs::read(tmp.join(QUOTA_MIRROR_FILE)).unwrap();
        assert_eq!(mirror, fs::read(tmp.join(ACCOUNTS_FILE)).unwrap());
        assert!(!mirror.is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn only_the_real_store_reaches_the_hooks_file() {
        let env = |config: Option<&'static str>| {
            move |k: &str| match k {
                "HOME" => Some("/home/x".to_string()),
                "CLAUDE_CONFIG_DIR" => config.map(str::to_string),
                _ => None,
            }
        };
        let real = SupportDir {
            root: PathBuf::from("/home/x/Library/Application Support/Tower"),
            demo: false,
        };
        assert_eq!(real.mirror_path(env(None)), Some("/home/x/.claude/quota-cache.json".into()));
        assert_eq!(real.mirror_path(env(Some("~/alt"))), Some("/home/x/alt/quota-cache.json".into()));
        let demo = SupportDir { demo: true, ..real.clone() };
        assert_eq!(demo.mirror_path(env(None)), Some(demo.root.join(QUOTA_MIRROR_FILE)));
        let copy = SupportDir { root: "/tmp/copy".into(), demo: false };
        assert_eq!(copy.mirror_path(env(None)), Some("/tmp/copy/quota-cache.json".into()));
    }

    /// A live store with one seat near its limit, one past its reset, and the
    /// rows of the other providers the local readers route on.
    fn reader_store(name: &str) -> (PathBuf, serde_json::Value) {
        let tmp = scratch(name);
        let now = tower_core::snapshot::apple_now();
        let row = |v: serde_json::Value| serde_json::from_value::<AccountSnapshot>(v).unwrap();
        let rows = HashMap::from([
            ("work@example.com".to_string(), row(serde_json::json!({
                "email": "work@example.com", "nickname": "work", "plan": "max",
                "fiveHourPct": 91.0, "fiveHourResetsAt": now + 3600.0,
                "weeklyPct": 40.5, "weeklyResetsAt": now + 90_000.0,
                "scoped": [{"label": "Fable", "percent": 12.0, "resetsAt": now + 90_000.0}],
                "capturedAt": now - 60.0
            }))),
            ("side@example.com".to_string(), row(serde_json::json!({
                "email": "side@example.com", "nickname": "side", "plan": "max",
                "fiveHourPct": 99.0, "fiveHourResetsAt": now - 5.0,
                "weeklyPct": 20.0, "weeklyResetsAt": now + 90_000.0,
                "capturedAt": now - 600.0
            }))),
            ("devin:devin@local".to_string(), row(serde_json::json!({
                "email": "devin@local", "nickname": "devin", "plan": "Max", "provider": "devin",
                "fiveHourPct": 0.0, "weeklyPct": 71.0, "capturedAt": now - 300.0
            }))),
        ]);
        let store = Store::live(SupportDir { root: tmp.clone(), demo: true });
        store.save(&rows).unwrap();
        let mirror = serde_json::from_slice(&fs::read(tmp.join(QUOTA_MIRROR_FILE)).unwrap()).unwrap();
        (tmp, mirror)
    }

    /// The fields the prompt hook, the status line and the station router take
    /// from the file. They fall silent on a missing one, so only this says so.
    #[test]
    fn the_mirror_has_every_field_its_readers_take() {
        let (tmp, mirror) = reader_store("readers");
        let work = &mirror["work@example.com"];
        for field in ["fiveHourPct", "fiveHourResetsAt", "weeklyPct", "weeklyResetsAt", "capturedAt"] {
            assert!(work[field].is_number(), "{field} is a number: {}", work[field]);
        }
        assert_eq!(work["nickname"], "work");
        assert!(work.get("provider").is_none(), "a Claude row has no provider; the status line selects on that");
        assert_eq!((&work["scoped"][0]["label"], &work["scoped"][0]["percent"]), (&"Fable".into(), &12.0.into()));
        assert_eq!(mirror["devin:devin@local"]["provider"], "devin");
        assert_eq!(mirror["side@example.com"]["fiveHourPct"], 0.0, "a passed reset is room again");
        let _ = fs::remove_dir_all(&tmp);
    }

    /// The same file through a real prompt hook, when one is named:
    /// `TOWER_QUOTA_HOOK=<script> cargo test -p tower-store quota_hook`.
    /// It gets a scratch home and config directory and no other environment.
    #[test]
    fn a_real_quota_hook_reads_the_mirror() {
        let Some(hook) = std::env::var_os("TOWER_QUOTA_HOOK") else {
            eprintln!("skipped: TOWER_QUOTA_HOOK names no hook");
            return;
        };
        let (tmp, _) = reader_store("hook");
        fs::write(
            tmp.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"work@example.com"}}"#,
        )
        .unwrap();
        let out = std::process::Command::new("/bin/bash")
            .arg(hook)
            .env_clear()
            .env("PATH", "/opt/homebrew/bin:/usr/bin:/bin")
            .env("HOME", &tmp)
            .env("CLAUDE_CONFIG_DIR", &tmp)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        eprintln!("{said}");
        assert!(out.status.success());
        assert!(said.contains("5-hour window at 91% for work"), "{said}");
        assert!(said.contains("best claude is side 80% room"), "the reset window counts as room: {said}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_second_menu_bar_app_is_refused_until_the_first_ends() {
        let tmp = scratch("gui");
        let store = Store::new(SupportDir { root: tmp.clone(), demo: true });
        let first = store.claim_gui();
        assert!(matches!(first, GuiClaim::Held(_)));
        assert!(matches!(store.claim_gui(), GuiClaim::Busy));
        drop(first);
        let swift = fs::File::create(tmp.join(SWIFT_GUI_LOCK_FILE)).unwrap();
        swift.lock().unwrap();
        assert!(matches!(store.claim_gui(), GuiClaim::Busy), "the Swift app counts as another one");
        drop(swift);
        assert!(matches!(store.claim_gui(), GuiClaim::Held(_)));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn no_lock_means_no_start() {
        let store = Store::new(SupportDir { root: "/nonexistent/tower".into(), demo: true });
        assert!(matches!(store.claim_gui(), GuiClaim::Failed(_)));
    }

    #[test]
    fn damaged_pause_list_points_to_retrust_all() {
        let root = scratch("damaged-pauses");
        let store = Store::new(SupportDir { root: root.clone(), demo: true });
        fs::write(root.join(READ_PAUSES_FILE), b"{broken").unwrap();
        assert_eq!(store.read_pauses().unwrap_err(), "Cannot read the paused items. Press Re-trust all in Tower.");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn held_renewals_accumulate_until_released() {
        let tmp = scratch("held");
        let store = Store::new(SupportDir { root: tmp.clone(), demo: true });
        assert!(store.held_renewals().unwrap().is_empty());
        store.hold_renewals(&["a@example.com".into()]).unwrap();
        store.hold_renewals(&["A@example.com".into(), "b@example.com".into()]).unwrap();
        assert_eq!(store.held_renewals().unwrap(), vec!["a@example.com", "b@example.com"]);
        assert_eq!(store.release_renewals().unwrap(), 2);
        assert!(store.held_renewals().unwrap().is_empty());
        fs::write(tmp.join(RENEWAL_HELD_FILE), b"{not json").unwrap();
        assert!(store.held_renewals().is_err());
        assert!(store.hold_renewals(&["c@example.com".into()]).is_err(), "a broken hold is never overwritten");
        assert!(store.release_renewals().is_err(), "nobody knows which seats it was for");
        assert_eq!(fs::read(tmp.join(RENEWAL_HELD_FILE)).unwrap(), b"{not json", "and it stays");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn the_active_seat_record_round_trips_with_its_provenance() {
        let tmp = scratch("seat");
        let store = Store::new(SupportDir { root: tmp.clone(), demo: true });
        let seat = VerifiedActiveSeat::from_profile("work@example.com", "ab".repeat(32), 7.0);
        store.save_active_seat(&seat).unwrap();
        assert_eq!(store.load_active_seat(), Some(seat));
        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(tmp.join(ACTIVE_SEAT_FILE)).unwrap()).unwrap();
        assert_eq!((raw["schema"].as_i64(), raw["source"].as_str()), (Some(2), Some("profile")));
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
