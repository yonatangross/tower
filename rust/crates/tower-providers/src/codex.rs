//! The Codex usage probe.
//!
//! Codex usage is asked of the Codex CLI itself, so the row is live even when no
//! session ran. The disk reader only advances when a session writes a rollout,
//! so an idle hour reads as stale. `codex app-server` answers
//! `account/rateLimits/read` over stdio with the plan's current windows:
//! verified live 2026-09-22 on codex-cli 0.155.1. Tower never touches the
//! ChatGPT token; the CLI does the call with its own login.

use serde::Deserialize;
use tower_core::AppleTime;

pub const REQUEST_ID: i64 = 2;
pub const OWNER_BEFORE_ID: i64 = 3;
pub const OWNER_AFTER_ID: i64 = 4;

pub const OPENING_REQUESTS: [&str; 3] = [
    r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"tower","version":"1"}}}"#,
    r#"{"method":"initialized"}"#,
    r#"{"id":3,"method":"account/read","params":{"refreshToken":false}}"#,
];
pub const RATE_LIMITS_REQUEST: &str =
    r#"{"id":2,"method":"account/rateLimits/read","params":null}"#;
pub const OWNER_AFTER_REQUEST: &str =
    r#"{"id":4,"method":"account/read","params":{"refreshToken":false}}"#;

/// One rate-limit window as the CLI reports it: percent used, the window's
/// length in minutes, and the reset instant in epoch seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub used_percent: Option<f64>,
    pub window_minutes: Option<i64>,
    pub resets_at: Option<AppleTime>,
}

impl Window {
    pub fn reset_date(&self) -> Option<AppleTime> {
        self.resets_at
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Credits {
    pub has_credits: Option<bool>,
    pub unlimited: Option<bool>,
    pub balance: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateLimits {
    pub primary: Option<Window>,
    pub secondary: Option<Window>,
    pub credits: Option<Credits>,
    pub plan_type: Option<String>,
}

/// A named refusal is the plan saying "spent", whatever the percent rounds to.
#[derive(Debug, Clone, PartialEq)]
pub struct Exhaustion {
    pub resets_at: Option<AppleTime>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub limits: Option<RateLimits>,
    pub free_resets: Option<tower_core::resets::Summary>,
    pub exhaustion: Option<Exhaustion>,
    pub captured_at: AppleTime,
}

/// A usage reading and the account the CLI itself said it answered for.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub reading: Reading,
    pub owner: String,
}

#[derive(Debug, Deserialize)]
struct Response {
    id: Option<i64>,
    result: Option<ResponseResult>,
}

#[derive(Debug, Deserialize)]
struct ResponseResult {
    #[serde(rename = "rateLimits")]
    rate_limits: Option<ResponseLimits>,
    #[serde(rename = "rateLimitResetCredits")]
    reset_credits: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ResponseLimits {
    primary: Option<ResponseWindow>,
    secondary: Option<ResponseWindow>,
    credits: Option<ResponseCredits>,
    #[serde(rename = "planType")]
    plan_type: Option<String>,
    #[serde(rename = "rateLimitReachedType")]
    rate_limit_reached_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResponseWindow {
    #[serde(rename = "usedPercent")]
    used_percent: Option<f64>,
    #[serde(rename = "windowDurationMins")]
    window_duration_mins: Option<i64>,
    #[serde(rename = "resetsAt")]
    resets_at: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ResponseCredits {
    #[serde(rename = "hasCredits")]
    has_credits: Option<bool>,
    unlimited: Option<bool>,
    balance: Option<String>,
}

fn convert_window(w: &ResponseWindow) -> Window {
    Window {
        used_percent: w.used_percent,
        window_minutes: w.window_duration_mins,
        // resetsAt is unix epoch on the wire; the store epoch is Apple time.
        resets_at: w.resets_at.map(|unix| unix - tower_core::APPLE_EPOCH_OFFSET),
    }
}

/// One app-server line into a reading, or None when it is not the answer to
/// our request or carries no windows. Pure, fixture-tested.
pub fn parse(line: &[u8], now: AppleTime) -> Option<Reading> {
    let r: Response = serde_json::from_slice(line).ok()?;
    if r.id != Some(REQUEST_ID) {
        return None;
    }
    let result = r.result?;
    let free_resets = result.reset_credits.as_ref().and_then(tower_core::resets::Summary::from_wire);
    let l = result.rate_limits?;
    let primary = l.primary.as_ref().map(convert_window);
    let secondary = l.secondary.as_ref().map(convert_window);
    primary.as_ref().and_then(|p| p.used_percent)?;
    let limits = RateLimits {
        primary,
        secondary,
        credits: l.credits.as_ref().map(|c| Credits {
            has_credits: c.has_credits,
            unlimited: c.unlimited,
            balance: c.balance.clone(),
        }),
        plan_type: l.plan_type.clone(),
    };
    // A named refusal is the plan saying "spent", whatever the percent rounds to.
    if let Some(reached) = l.rate_limit_reached_type.filter(|s| !s.is_empty()) {
        // Reopens when the full window does: the latest reset among windows at
        // 100%, else the primary window's.
        let full = [limits.primary.as_ref(), limits.secondary.as_ref()]
            .into_iter()
            .flatten()
            .filter(|w| w.used_percent.unwrap_or(0.0) >= 100.0)
            .filter_map(|w| w.reset_date())
            .reduce(f64::max);
        // The windows of this answer travel with the refusal: the fold pins
        // the ones it carries and leaves the others unknown.
        return Some(Reading {
            limits: Some(limits.clone()),
            free_resets,
            exhaustion: Some(Exhaustion {
                resets_at: full.or(limits.primary.as_ref().and_then(|p| p.reset_date())),
                message: format!("Codex {}", reached.replace('_', " ")),
            }),
            captured_at: now,
        });
    }
    Some(Reading {
        limits: Some(limits),
        free_resets,
        exhaustion: None,
        captured_at: now,
    })
}

/// Walks one read's three replies in their one valid order: owner, quota,
/// owner. Any other reply, an error, or an owner that moved ends the read with
/// no answer, because a reading nobody can attribute is not published.
#[derive(Debug, Default)]
pub struct AnswerCollector {
    before: Option<String>,
    after: Option<String>,
    reading: Option<Reading>,
    failed: bool,
}

impl AnswerCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_done(&self) -> bool {
        self.failed || self.after.is_some()
    }

    pub fn answer(self) -> Option<Answer> {
        if self.failed {
            return None;
        }
        let reading = self.reading?;
        let before = self.before?;
        let after = self.after?;
        if !before.eq_ignore_ascii_case(&after) {
            return None;
        }
        Some(Answer {
            reading,
            owner: before,
        })
    }

    fn owner_in(message: &serde_json::Value) -> Option<String> {
        message
            .get("result")?
            .get("account")?
            .get("email")?
            .as_str()
            .filter(|e| !e.is_empty())
            .map(str::to_string)
    }

    /// Takes one line and returns the request to send next, if this reply
    /// earned one.
    pub fn add(&mut self, line: &[u8], now: AppleTime) -> Option<&'static str> {
        if self.is_done() {
            return None;
        }
        let message: serde_json::Value = match serde_json::from_slice(line) {
            Ok(m) => m,
            Err(_) => return None,
        };
        let id = message.get("id").and_then(|i| i.as_i64())?;
        if ![REQUEST_ID, OWNER_BEFORE_ID, OWNER_AFTER_ID].contains(&id) {
            return None;
        }
        if self.before.is_none() && id == OWNER_BEFORE_ID {
            if let Some(owner) = Self::owner_in(&message) {
                self.before = Some(owner);
                return Some(RATE_LIMITS_REQUEST);
            }
        }
        if self.before.is_some() && self.reading.is_none() && id == REQUEST_ID {
            if let Some(parsed) = parse(line, now) {
                self.reading = Some(parsed);
                return Some(OWNER_AFTER_REQUEST);
            }
        }
        if self.reading.is_some() && id == OWNER_AFTER_ID {
            if let Some(owner) = Self::owner_in(&message) {
                self.after = Some(owner);
                return None;
            }
        }
        self.failed = true;
        None
    }
}

/// Spawns `codex app-server`, asks once, and stops it. None on any failure
/// (no binary, timeout, not signed in, unparseable): the caller falls back to
/// the disk reader, so a broken CLI costs freshness, never a wrong number.
/// Eight seconds: the probe runs beside the Cursor fetch, so a hung CLI must
/// never become the slowest part of a refresh. A CLI that cannot name its
/// account also answers None, so its numbers are never attributed by guesswork.
pub fn fetch(timeout_secs: u64, now: impl Fn() -> AppleTime) -> Option<Answer> {
    let bin = binary()?;
    fetch_with(bin, timeout_secs, now)
}

/// A login-item app has no shell PATH, so the installers' locations are checked.
pub fn binary() -> Option<std::path::PathBuf> {
    let home = std::env::var("HOME").ok()?;
    [
        std::path::PathBuf::from(&home).join(".local/bin/codex"),
        std::path::PathBuf::from("/opt/homebrew/bin/codex"),
        std::path::PathBuf::from("/usr/local/bin/codex"),
    ]
    .into_iter()
    .find(|p| {
        std::fs::metadata(p)
            .map(|m| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    m.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    m.is_file()
                }
            })
            .unwrap_or(false)
    })
}

fn fetch_with(bin: std::path::PathBuf, timeout_secs: u64, now: impl Fn() -> AppleTime) -> Option<Answer> {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    let child = Command::new(bin)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut guard = ChildGuard(child);
    let child = &mut guard.0;

    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let payload = OPENING_REQUESTS.join("\n") + "\n";
    stdin.write_all(payload.as_bytes()).ok()?;
    stdin.flush().ok()?;

    // Replies are read on a helper thread so the timeout is a wall clock the
    // probe controls, not a blocked read it cannot leave.
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let mut collector = AnswerCollector::new();
    loop {
        if collector.is_done() {
            break;
        }
        let remaining = deadline.checked_duration_since(std::time::Instant::now());
        let Some(remaining) = remaining else { break };
        let Ok(line) = rx.recv_timeout(remaining) else { break };
        if let Some(next) = collector.add(line.as_bytes(), now()) {
            if writeln!(stdin, "{next}").and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    }
    // The guard drops here: the child is terminated whether the walk finished,
    // timed out, or the pipe broke.
    collector.answer()
}

// MARK: Identity

/// The Codex account's email and plan, read from the id_token in
/// ~/.codex/auth.json. This is a plain JWT; only the payload's public claims
/// are read and the token is never sent anywhere, so no signature check is
/// needed or wanted.
pub struct Identity {
    pub email: String,
    pub plan: String,
}

pub fn identity(home: &std::path::Path) -> Option<Identity> {
    let data = std::fs::read(home.join(".codex/auth.json")).ok()?;
    let root: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let id_token = root.get("tokens")?.get("id_token")?.as_str()?;
    let payload = id_token.split('.').nth(1)?;
    let raw = crate::cursor::base64url_decode(payload)?;
    let claims: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let email = claims.get("email")?.as_str()?.to_string();
    if email.is_empty() {
        return None;
    }
    let plan = claims
        .get("https://api.openai.com/auth")
        .and_then(|a| a.get("chatgpt_plan_type"))
        .and_then(|p| p.as_str())
        .unwrap_or("?")
        .to_string();
    Some(Identity { email, plan })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: AppleTime = 1_000_000.0;

    fn owner_line(id: i64, email: &str) -> String {
        format!(r#"{{"id":{id},"result":{{"account":{{"email":"{email}"}}}}}}"#)
    }

    fn limits_line(used: f64) -> String {
        format!(
            r#"{{"id":2,"result":{{"rateLimits":{{"primary":{{"usedPercent":{used},"windowDurationMins":300,"resetsAt":1785000000.0}},"secondary":{{"usedPercent":10.0,"windowDurationMins":10080,"resetsAt":1785600000.0}},"planType":"pro"}}}}}}"#
        )
    }

    #[test]
    fn parses_windows_and_converts_epoch() {
        let reading = parse(limits_line(72.0).as_bytes(), NOW).expect("parses");
        let limits = reading.limits.unwrap();
        assert_eq!(limits.primary.unwrap().used_percent, Some(72.0));
        assert_eq!(limits.plan_type.as_deref(), Some("pro"));
    }

    #[test]
    fn rejects_replies_to_other_requests() {
        let other = r#"{"id":99,"result":{"rateLimits":{"primary":{"usedPercent":50.0}}}}"#;
        assert!(parse(other.as_bytes(), NOW).is_none());
    }

    #[test]
    fn rejects_missing_primary_percent() {
        let line = r#"{"id":2,"result":{"rateLimits":{"secondary":{"usedPercent":10.0}}}}"#;
        assert!(parse(line.as_bytes(), NOW).is_none());
    }

    #[test]
    fn named_refusal_becomes_exhaustion() {
        let line = r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":100.0,"resetsAt":1785000000.0},"rateLimitReachedType":"weekly_limit"}}}"#;
        let reading = parse(line.as_bytes(), NOW).expect("parses");
        let exhaustion = reading.exhaustion.expect("exhaustion");
        assert!(reading.limits.is_some(), "this answer's windows travel with the refusal");
        assert_eq!(exhaustion.message, "Codex weekly limit");
        assert!(exhaustion.resets_at.is_some());
    }

    #[test]
    fn collector_walks_owner_quota_owner() {
        let mut c = AnswerCollector::new();
        let next = c.add(owner_line(3, "work@example.com").as_bytes(), NOW);
        assert_eq!(next, Some(RATE_LIMITS_REQUEST));
        let next = c.add(limits_line(72.0).as_bytes(), NOW);
        assert_eq!(next, Some(OWNER_AFTER_REQUEST));
        let next = c.add(owner_line(4, "work@example.com").as_bytes(), NOW);
        assert_eq!(next, None);
        assert!(c.is_done());
        let answer = c.answer().expect("a complete walk answers");
        assert_eq!(answer.owner, "work@example.com");
    }

    #[test]
    fn owner_that_moved_voids_the_reading() {
        let mut c = AnswerCollector::new();
        c.add(owner_line(3, "work@example.com").as_bytes(), NOW);
        c.add(limits_line(72.0).as_bytes(), NOW);
        c.add(owner_line(4, "other@example.com").as_bytes(), NOW);
        assert!(c.answer().is_none(), "a moved owner is never attributed by guesswork");
    }

    #[test]
    fn out_of_order_reply_fails() {
        let mut c = AnswerCollector::new();
        // Quota before the owner bracket opens: the walk is invalid.
        let next = c.add(limits_line(72.0).as_bytes(), NOW);
        assert_eq!(next, None);
        assert!(c.failed);
        assert!(c.answer().is_none());
    }

    #[test]
    fn owner_case_insensitive_match() {
        let mut c = AnswerCollector::new();
        c.add(owner_line(3, "Work@example.com").as_bytes(), NOW);
        c.add(limits_line(72.0).as_bytes(), NOW);
        c.add(owner_line(4, "work@example.com").as_bytes(), NOW);
        assert!(c.answer().is_some());
    }

    #[test]
    fn empty_owner_never_counts() {
        let mut c = AnswerCollector::new();
        let next = c.add(owner_line(3, "").as_bytes(), NOW);
        assert_eq!(next, None);
        assert!(c.failed, "an ownerless first reply cannot start the bracket");
    }
}
