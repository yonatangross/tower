//! tower-keychain: Keychain access for Tower.
//!
//! Two distinct paths, ported from Core.swift and AccountRefresh.swift:
//!
//! 1. THE ACTIVE LOGIN. Claude Code owns that item and its ACL trusts the
//!    Apple-signed `/usr/bin/security` binary, so reads shell out:
//!    `security find-generic-password -s <service> [-a <account>] -w`.
//!    A direct Security-framework read from Tower's own ad-hoc-signed build
//!    may need new permission after a rebuild. A first external read can
//!    prompt. Remember refusals until the item changes or the user retries.
//!
//! 2. TOWER-OWNED SEAT ITEMS. Written with a legacy Keychain ACL trusting ONLY
//!    the running Tower build's designated code requirement - never the security
//!    CLI, which would let any user process read seat tokens. That write path
//!    needs SecAccessCreate/SecItemAdd FFI and is mapped in SPIKE.md; this crate
//!    ships the model and the whole read side first.

pub mod ffi;
pub mod prefs;
pub mod seats;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::process::Command;

pub const DEFAULT_SERVICE: &str = "Claude Code-credentials";

/// Claude Code 2.1.283+ scopes the keychain service by the normalized config
/// directory: `Claude Code-credentials-<first 4 bytes of sha256, hex>`.
/// A scoped session must only read its own service, otherwise another seat can
/// become this process's active login.
pub fn credential_service(config_dir: Option<&str>) -> String {
    let Some(dir) = config_dir else {
        return DEFAULT_SERVICE.to_string();
    };
    if dir.is_empty() {
        return DEFAULT_SERVICE.to_string();
    }
    scoped_service_for(dir)
}

pub fn scoped_service_for(config_dir: &str) -> String {
    // Swift uses precomposedStringWithCanonicalMapping (NFC). Rust strings are
    // already unicode-normalized agnostic; NFC normalization of an already-NFC
    // path is identity, and config dirs are conventionally ASCII.
    let digest = Sha256::digest(config_dir.as_bytes());
    let suffix: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{DEFAULT_SERVICE}-{suffix}")
}

pub fn sha256_hex(data: &str) -> String {
    Sha256::digest(data.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One item sharing a service name, described by service, account and modification
/// time. Comes from `security dump-keychain` attribute listing, never `-w`:
/// enumerating candidates must not move secret bytes through this process.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemRef {
    pub service: String,
    pub account: String,
    /// Apple-time modification instant, when the dump carried one.
    pub modified_at: Option<f64>,
}

/// The external security process does not inherit our interaction gate.
/// Exit 44 means a missing item, not a denied read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFailure {
    Refused,
    Timeout,
    Unavailable,
    Paused,
}

pub type LoginPauses = std::collections::HashMap<String, Option<f64>>;

const SECURITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn bounded(program: &str, args: &[&str], timeout: std::time::Duration) -> Result<Option<String>, ReadFailure> {
    use std::io::Read;
    let mut child = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| ReadFailure::Unavailable)?;
    let mut stdout = child.stdout.take().ok_or(ReadFailure::Unavailable)?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let _ = tx.send(text);
    });
    // One deadline for the output and the exit: a child can close its output
    // and still keep running.
    let deadline = std::time::Instant::now() + timeout;
    let text = rx.recv_timeout(timeout).ok();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.code() == Some(44) => return Ok(None),
            Ok(Some(status)) if !status.success() => return Err(ReadFailure::Refused),
            Ok(Some(_)) => return text.map(Some).ok_or(ReadFailure::Timeout),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ReadFailure::Timeout);
            }
        }
    }
}

/// A missing timestamp is not evidence of a change. Only a confirmed
/// change or a user retry can release a paused item.
pub fn guarded_read<T>(
    item: &ItemRef,
    pauses: &mut LoginPauses,
    unlocked: impl Fn() -> bool,
    read: impl FnOnce() -> Result<Option<T>, ReadFailure>,
) -> Result<Option<T>, ReadFailure> {
    let key = sha256_hex(&format!("{}\0{}", item.service, item.account));
    if let Some(previous) = pauses.get(&key) {
        if !matches!((*previous, item.modified_at), (Some(a), Some(b)) if a != b) {
            return Err(ReadFailure::Paused);
        }
    }
    if !unlocked() {
        return Err(ReadFailure::Unavailable);
    }
    let result = read();
    match result {
        Err(ReadFailure::Refused | ReadFailure::Timeout) if unlocked() => {
            pauses.insert(key, item.modified_at);
        }
        Ok(_) => { pauses.remove(&key); }
        _ => {}
    }
    result
}

/// Parse `security dump-keychain` output into item refs for one service.
/// One dump block per item; only class, service, account and modification time
/// are read. Secret bytes never appear in a dump without -d, and we never pass it.
pub fn parse_item_refs(dump: &str, service: &str) -> Vec<ItemRef> {
    parse_item_refs_matching(dump, |s| s == service)
}

#[allow(unused_assignments)]
pub fn parse_item_refs_matching(dump: &str, matches: impl Fn(&str) -> bool) -> Vec<ItemRef> {
    let mut refs = Vec::new();
    let mut is_generic = false;
    let mut svce: Option<String> = None;
    let mut acct: Option<String> = None;
    let mut mdat: Option<f64> = None;

    macro_rules! flush {
        () => {
            if is_generic {
                if let (Some(s), Some(a)) = (&svce, &acct) {
                    if matches(s) && !a.is_empty() {
                        refs.push(ItemRef {
                            service: s.clone(),
                            account: a.clone(),
                            modified_at: mdat,
                        });
                    }
                }
            }
            is_generic = false;
            svce = None;
            acct = None;
            mdat = None;
        };
    }

    for line in dump.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("keychain:") || trimmed.starts_with("class:") {
            flush!();
            is_generic = trimmed.starts_with("class:") && trimmed.contains("\"genp\"");
        } else if trimmed.starts_with("\"svce\"") {
            svce = blob(trimmed);
        } else if trimmed.starts_with("\"acct\"") {
            acct = blob(trimmed);
        } else if trimmed.starts_with("\"mdat\"") {
            mdat = last_quoted(trimmed).and_then(parse_dump_date);
        }
    }
    flush!();
    return refs;

    fn blob(line: &str) -> Option<String> {
        let start = line.find("=\"")? + 2;
        let rest = &line[start..];
        let end = rest.rfind('"')?;
        Some(rest[..end].to_string())
    }

    /// Timedate lines carry the raw hex first and the readable date last; take the
    /// last quoted run.
    fn last_quoted(line: &str) -> Option<&str> {
        let end = line.rfind('"')?;
        let start = line[..end].rfind('"')?;
        Some(&line[start + 1..end])
    }

    /// "2026-09-23 11:51:30 +0000" -> apple-time seconds. Parsed without chrono:
    /// the format is fixed and the math is civil-date arithmetic.
    fn parse_dump_date(s: &str) -> Option<f64> {
        let unix = parse_unix_datetime(s)?;
        Some(unix - tower_epoch_offset())
    }
}

fn tower_epoch_offset() -> f64 {
    978_307_200.0
}

/// Days-from-civil algorithm (Howard Hinnant), no dependency.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((m as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn parse_unix_datetime(s: &str) -> Option<f64> {
    // "2026-09-23 11:51:30 +0000"
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    let mut unix = (days * 86_400 + hour * 3600 + min * 60 + sec) as f64;
    // Timezone suffix like +0000 or -0530, when present.
    if s.len() >= 24 {
        let sign = if s.get(19..20)? == "+" { 1.0 } else { -1.0 };
        let tzh: f64 = s.get(20..22)?.parse().ok()?;
        let tzm: f64 = s.get(22..24)?.parse().ok()?;
        unix -= sign * (tzh * 3600.0 + tzm * 60.0);
    }
    Some(unix)
}

/// Try order for credential service items: the account Claude Code writes under
/// first, then every other item newest-modified first. Parsing still decides
/// which one is real; ordering only decides which item is asked first.
pub fn ordered_item_refs(refs: &[ItemRef], preferred_account: Option<&str>) -> Vec<ItemRef> {
    let mut sorted = refs.to_vec();
    sorted.sort_by(|a, b| {
        let a_pref = Some(a.account.as_str()) == preferred_account;
        let b_pref = Some(b.account.as_str()) == preferred_account;
        if a_pref != b_pref {
            return if a_pref {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        b.modified_at
            .unwrap_or(f64::NEG_INFINITY)
            .partial_cmp(&a.modified_at.unwrap_or(f64::NEG_INFINITY))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    sorted
}

/// The `claudeAiOauth` object Claude Code writes, as one credential.
/// Separate from the security call so the parse is testable on real item bytes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClaudeCredential {
    pub service: String,
    pub access_token: String,
    pub subscription_type: String,
    pub rate_limit_tier: Option<String>,
    /// Unix seconds; the wire value is milliseconds.
    pub expires_at: Option<f64>,
    pub email_hint: Option<String>,
    /// The pair travels together into the retained seat, so the seat can be
    /// renewed once the CLI has moved on to another login.
    pub refresh_token: Option<String>,
    pub scopes: Vec<String>,
}

pub fn parse_credential(data: &[u8], service: &str, email_hint: Option<&str>) -> Option<ClaudeCredential> {
    let root: serde_json::Value = serde_json::from_slice(data).ok()?;
    let o = root.get("claudeAiOauth")?;
    let token = o.get("accessToken")?.as_str()?;
    if token.is_empty() {
        return None;
    }
    let exp = o
        .get("expiresAt")
        .and_then(|v| v.as_f64())
        .map(|ms| ms / 1000.0);
    Some(ClaudeCredential {
        service: service.to_string(),
        access_token: token.to_string(),
        subscription_type: o
            .get("subscriptionType")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string(),
        rate_limit_tier: o.get("rateLimitTier").and_then(|v| v.as_str()).map(str::to_string),
        expires_at: exp,
        email_hint: email_hint.map(str::to_string),
        refresh_token: o.get("refreshToken").and_then(|v| v.as_str()).map(str::to_string),
        scopes: o
            .get("scopes")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
    })
}

/// The testable core of the active-credential scan: walk the refs in order and
/// return the first item that parses to a token-bearing credential. An item with
/// no access token - the "unknown" stub in particular - is skipped by the parse
/// and can never be the answer, however recent its modification date.
pub fn first_credential(
    refs: &[ItemRef],
    preferred_account: Option<&str>,
    read: impl Fn(&str) -> Option<Vec<u8>>,
    service: &str,
    email_hint: Option<&str>,
) -> Option<ClaudeCredential> {
    for r in ordered_item_refs(refs, preferred_account) {
        if let Some(data) = read(&r.account) {
            if let Some(cred) = parse_credential(&data, service, email_hint) {
                return Some(cred);
            }
        }
    }
    None
}

/// The metadata query contains no payload. Both refresh and manual renewal
/// use the same item gate, under the cross-process seat lock.
pub fn active_credential(
    service: &str,
    preferred: Option<&str>,
    pauses: &mut LoginPauses,
) -> Result<Option<ClaudeCredential>, ReadFailure> {
    active_with(service, preferred, pauses, seats::unlocked, |args| {
        bounded("/usr/bin/security", args, SECURITY_TIMEOUT)
    })
}

fn active_with(
    service: &str,
    preferred: Option<&str>,
    pauses: &mut LoginPauses,
    unlocked: impl Fn() -> bool,
    security: impl Fn(&[&str]) -> Result<Option<String>, ReadFailure>,
) -> Result<Option<ClaudeCredential>, ReadFailure> {
    if !unlocked() { return Err(ReadFailure::Unavailable); }
    let Some(dump) = security(&["dump-keychain"])? else { return Ok(None) };
    let refs = parse_item_refs(&dump, service);
    for item in ordered_item_refs(&refs, preferred) {
        // An unreadable login might be active. Picking an older one instead
        // would let the roster renew the real active account's token.
        let raw = guarded_read(&item, pauses, &unlocked, || {
            security(&["find-generic-password", "-s", service, "-a", &item.account, "-w"])
        })?;
        if let Some(raw) = raw {
            if let Some(cred) = parse_credential(raw.trim().as_bytes(), service, None) {
                return Ok(Some(cred));
            }
        }
    }
    Ok(None)
}

/// The account name Claude Code writes under: $USER, or "unknown" when the
/// session has none. Sessions without $USER are exactly how the tokenless
/// "unknown" stub item appears.
pub fn login_account_name() -> Option<String> {
    std::env::var("USER").ok().filter(|u| !u.is_empty())
}

impl ClaudeCredential {
    /// An access token with no expiry is not demonstrably safe to use. Claude
    /// Code normally writes this field; treat a malformed or older item as
    /// needing login rather than gambling with an undocumented renewal path.
    /// `now` is unix seconds here, matching the wire conversion at parse time.
    pub fn is_expired_unix(&self, now_unix: f64) -> bool {
        match self.expires_at {
            None => true,
            Some(exp) => exp <= now_unix,
        }
    }

    /// A seat Tower can renew: it has a refresh token to present.
    pub fn can_renew(&self) -> bool {
        self.refresh_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bound_covers_a_child_that_closed_its_output() {
        let start = std::time::Instant::now();
        let got = bounded("/bin/sh", &["-c", "exec >&-; sleep 30"], std::time::Duration::from_millis(100));
        assert_eq!(got, Err(ReadFailure::Timeout));
        assert!(start.elapsed() < std::time::Duration::from_millis(900), "waited {:?}", start.elapsed());
    }

    #[test]
    fn a_read_nobody_answers_ends_at_its_bound() {
        let start = std::time::Instant::now();
        assert_eq!(bounded("/bin/sleep", &["30"], std::time::Duration::from_secs(1)), Err(ReadFailure::Timeout));
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(bounded("/bin/echo", &["ok"], std::time::Duration::from_secs(5)).unwrap().as_deref(), Some("ok\n"));
        assert_eq!(bounded("/usr/bin/false", &[], std::time::Duration::from_secs(5)), Err(ReadFailure::Refused));
    }

    const DUMP: &str = r#"keychain: "/Users/x/Library/Keychains/login.keychain-db"
class: "genp"
attributes:
    0x00000007 <blob>="Claude Code-credentials"
    "acct"<blob>="unknown"
    "svce"<blob>="Claude Code-credentials"
    "mdat"<timedate>=0x32303236303932333131353133305A2020  "2026-09-23 11:51:30 +0000"
keychain: "/Users/x/Library/Keychains/login.keychain-db"
class: "genp"
attributes:
    "acct"<blob>="yonatan"
    "svce"<blob>="Claude Code-credentials"
    "mdat"<timedate>=0x32303236313132333131353133305A2020  "2026-11-23 11:51:30 +0000"
keychain: "/Users/x/Library/Keychains/login.keychain-db"
class: "inet"
attributes:
    "acct"<blob>="other"
    "svce"<blob>="Claude Code-credentials"
"#;

    #[test]
    fn active_search_stops_before_an_older_login_on_refusal_or_pause() {
        use std::cell::Cell;
        let dump = ["older", "desk"].map(|account| format!(
            "class: \"genp\"\n\"acct\"<blob>=\"{account}\"\n\"svce\"<blob>=\"{DEFAULT_SERVICE}\"\n"
        )).concat();
        let reads = Cell::new(0);
        let fake = |args: &[&str]| {
            if args == ["dump-keychain"] {
                return Ok(Some(dump.clone()));
            }
            reads.set(reads.get() + 1);
            match args[4] {
                "desk" => Err(ReadFailure::Refused),
                "older" => Ok(Some(r#"{"claudeAiOauth":{"accessToken":"old"}}"#.into())),
                _ => panic!("unexpected account"),
            }
        };
        let mut paused = LoginPauses::new();
        for expected in [ReadFailure::Refused, ReadFailure::Paused] {
            let result = active_with(DEFAULT_SERVICE, Some("desk"), &mut paused, || true, fake);
            assert_eq!(result.err(), Some(expected));
            assert_eq!(reads.get(), 1);
        }
    }

    #[test]
    fn fake_security_pauses_refusal_and_timeout_but_not_exit_44() {
        use std::cell::Cell;
        use std::time::Duration;
        let service = "demo-login";
        for (script, failure) in [
            ("exit 44", None),
            ("exit 1", Some(ReadFailure::Refused)),
            ("exec /bin/sleep 3", Some(ReadFailure::Timeout)),
        ] {
            let attempts = Cell::new(0);
            let year = Cell::new(2025);
            let fake = |args: &[&str]| {
                if args == ["dump-keychain"] {
                    return Ok(Some(format!(
                        "class: \"genp\"\n\"acct\"<blob>=\"desk\"\n\"svce\"<blob>=\"demo-login\"\n\"mdat\"<timedate>=\"{}-01-01 00:00:00 +0000\"\n",
                        year.get()
                    )));
                }
                assert_eq!(args, ["find-generic-password", "-s", service, "-a", "desk", "-w"]);
                attempts.set(attempts.get() + 1);
                bounded("/bin/sh", &["-c", script], Duration::from_millis(200))
            };
            let mut paused = LoginPauses::new();
            let mut poll = || active_with(service, Some("desk"), &mut paused, || true, fake).err();
            assert_eq!(poll(), failure);
            assert_eq!(poll(), failure.map(|_| ReadFailure::Paused));
            assert_eq!(attempts.get(), if failure.is_some() { 1 } else { 2 });
            year.set(2026);
            assert_eq!(poll(), failure);
            assert_eq!(attempts.get(), if failure.is_some() { 2 } else { 3 });
        }
    }

    #[test]
    fn login_pause_requires_a_proven_change_and_an_unlocked_keychain() {
        use std::cell::Cell;
        let mut paused = LoginPauses::new();
        let mut item = ItemRef { service: "demo".into(), account: "desk".into(), modified_at: Some(20.0) };
        let unlocked = Cell::new(true);
        let refused = || Err::<Option<()>, _>(ReadFailure::Refused);
        let _ = guarded_read(&item, &mut paused, || unlocked.get(), || {
            unlocked.set(false);
            refused()
        });
        assert!(paused.is_empty());
        assert_eq!(guarded_read::<()>(&item, &mut paused, || false, || panic!("locked")), Err(ReadFailure::Unavailable));
        let _ = guarded_read(&item, &mut paused, || true, refused);
        item.modified_at = None;
        assert_eq!(guarded_read::<()>(&item, &mut paused, || true, || panic!("no date")), Err(ReadFailure::Paused));
        item.account = "other".into();
        assert_eq!(guarded_read(&item, &mut paused, || true, || Ok(Some(1))), Ok(Some(1)));
    }

    #[test]
    fn parses_generic_items_only() {
        let refs = parse_item_refs(DUMP, "Claude Code-credentials");
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].account, "unknown");
        assert_eq!(refs[1].account, "yonatan");
        assert!(refs[0].modified_at.is_some());
    }

    #[test]
    fn ordered_puts_preferred_first_then_newest() {
        let refs = parse_item_refs(DUMP, "Claude Code-credentials");
        let ordered = ordered_item_refs(&refs, Some("yonatan"));
        assert_eq!(ordered[0].account, "yonatan");
        // Without a preference the newer item leads.
        let ordered = ordered_item_refs(&refs, None);
        assert_eq!(ordered[0].account, "yonatan");
    }

    #[test]
    fn credential_parse_requires_access_token() {
        let good = br#"{"claudeAiOauth":{"accessToken":"tok","subscriptionType":"max","expiresAt":1785000000000,"refreshToken":"ref","scopes":["user:profile"]}}"#;
        let cred = parse_credential(good, DEFAULT_SERVICE, None).expect("parses");
        assert_eq!(cred.access_token, "tok");
        assert_eq!(cred.refresh_token.as_deref(), Some("ref"));
        assert_eq!(cred.expires_at, Some(1_785_000_000.0));
        let stub = br#"{"claudeAiOauth":{"accessToken":""}}"#;
        assert!(parse_credential(stub, DEFAULT_SERVICE, None).is_none());
        let noauth = br#"{"somethingElse":{}}"#;
        assert!(parse_credential(noauth, DEFAULT_SERVICE, None).is_none());
    }

    #[test]
    fn first_credential_skips_tokenless_stub() {
        let refs = parse_item_refs(DUMP, "Claude Code-credentials");
        let read = |account: &str| -> Option<Vec<u8>> {
            match account {
                "unknown" => Some(br#"{"claudeAiOauth":{"accessToken":""}}"#.to_vec()),
                "yonatan" => Some(br#"{"claudeAiOauth":{"accessToken":"real"}}"#.to_vec()),
                _ => None,
            }
        };
        let cred = first_credential(&refs, None, read, DEFAULT_SERVICE, None);
        assert_eq!(cred.unwrap().access_token, "real");
    }

    #[test]
    fn scoped_service_uses_sha256_suffix() {
        let svc = scoped_service_for("/Users/x/.claude");
        assert!(svc.starts_with("Claude Code-credentials-"));
        assert_eq!(svc.len(), "Claude Code-credentials-".len() + 8);
        assert_eq!(credential_service(None), DEFAULT_SERVICE);
        assert_eq!(credential_service(Some("")), DEFAULT_SERVICE);
    }

    #[test]
    fn dump_date_math() {
        // 2026-09-23 11:51:30 +0000 in unix seconds.
        let unix = parse_unix_datetime("2026-09-23 11:51:30 +0000").unwrap();
        assert_eq!(unix as i64, 1_790_164_290);
    }
}
