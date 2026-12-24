//! The multi-seat Claude roster: renewal-aware collection and reconciliation.
//!
//! Port of ClaudeRoster.collect/apply from AccountRefresh.swift. One cycle
//! walks the CLI credential first (so the verified active email is known
//! before any retained seat is considered), dedupes identical tokens, renews
//! seats inside their lead or after a 401, and reconciles every roster row:
//! successful observations clear needs-login only for the account fetched.

use tower_core::AppleTime;
use tower_core::AccountSnapshot;
use tower_providers::claude::{renewal_can_attempt, renewal_decision, RenewalDecision, RenewalSeat};

/// One credential in the walk: the CLI's own or a retained seat's.
#[derive(Debug, Clone)]
pub struct RosterCredential {
    pub service: String,
    pub access_token: String,
    pub subscription_type: String,
    pub rate_limit_tier: Option<String>,
    pub expires_at_unix: Option<f64>,
    pub email_hint: Option<String>,
    pub refresh_token: Option<String>,
    pub scopes: Vec<String>,
    /// The keychain default service marks the machine-global CLI credential.
    pub is_cli: bool,
}

impl RosterCredential {
    fn as_seat(&self) -> RenewalSeat {
        RenewalSeat {
            service: self.service.clone(),
            email_hint: self.email_hint.clone(),
            access_token: self.access_token.clone(),
            refresh_token: self.refresh_token.clone(),
            scopes: self.scopes.clone(),
            expires_at_unix: self.expires_at_unix,
        }
    }

    fn is_expired(&self, now_unix: f64) -> bool {
        self.expires_at_unix.map(|e| e <= now_unix).unwrap_or(true)
    }
}

/// What a fetch answered. The error carries the email when the server gave
/// one (a refusal can still name its account), and `expired` marks the
/// server-side refusal of a token Tower thought was valid, which earns one
/// renewal and one retry.
pub type FetchResult = Result<(String, tower_providers::claude::UsageResponse), FetchError>;

pub struct FetchError {
    pub message: String,
    pub email: Option<String>,
    pub expired: bool,
}

pub struct Success {
    pub credential: RosterCredential,
    pub email: String,
    pub usage: tower_providers::claude::UsageResponse,
}

pub struct Failure {
    pub credential: RosterCredential,
    pub email: Option<String>,
    pub message: String,
}

/// The observation one cycle produces. The loop itself is pure over its
/// injected closures.
pub struct Observation {
    pub successes: Vec<Success>,
    pub failures: Vec<Failure>,
    pub expired: Vec<RosterCredential>,
    pub active_email: Option<String>,
    pub verified_active_email: Option<String>,
    /// email -> why renewal failed, for rows that then read expired.
    pub renewal_failures: Vec<(String, String)>,
    /// Seats the cycle renewed, each saved before the walk went on.
    pub renewed: Vec<RenewedPair>,
    /// Services of renewed seats whose new pair did not save, and why.
    pub unsaved: Vec<(String, String)>,
    /// Seats whose refresh token the server declared dead; the caller drops
    /// the token so the loop stops asking.
    pub rejected: Vec<RosterCredential>,
}

pub struct RenewedPair {
    pub service: String,
    pub email_hint: Option<String>,
    pub previous_access_token: String,
    pub new_access_token: String,
    pub new_refresh_token: String,
    pub new_scopes: Vec<String>,
    pub expires_at_unix: f64,
    pub subscription_type: String,
    pub rate_limit_tier: Option<String>,
}

/// One renewal attempt's outcome, normalised for the loop.
pub enum RenewReply {
    Renewed {
        access_token: String,
        refresh_token: String,
        scopes: Vec<String>,
        expires_at_unix: f64,
    },
    Rejected(String),
    Unavailable(String),
}

/// The collect loop, pure over injected fetch and renew. Ported semantics:
/// - the same observed login never issues duplicate requests
/// - a failed early renewal is not fatal while the current token still works
/// - the server refusing a token earns exactly one renewal and one retry
/// - when the active seat is unverified the renewal guard fails closed
pub fn collect(
    credentials: &[RosterCredential],
    now_unix: f64,
    fetch: &dyn Fn(&RosterCredential) -> FetchResult,
    renew: &dyn Fn(&RosterCredential) -> RenewReply,
) -> Observation {
    collect_holding(credentials, now_unix, fetch, renew, &|_| None, &[])
}

/// `collect`, never renewing the seats in `held`: their refresh token may
/// still be the Swift app's, and spending it here signs the seat out there.
/// A held seat is read while its access token lasts, then says why it stopped.
///
/// `save` stores a renewed pair, or says why it did not. It runs before anything
/// else does: the old refresh token is spent, so until the new one is stored the
/// sign-in exists only in this process.
pub fn collect_holding(
    credentials: &[RosterCredential],
    now_unix: f64,
    fetch: &dyn Fn(&RosterCredential) -> FetchResult,
    renew: &dyn Fn(&RosterCredential) -> RenewReply,
    save: &dyn Fn(&RenewedPair) -> Option<String>,
    held: &[String],
) -> Observation {
    let mut successes = Vec::new();
    let mut failures = Vec::new();
    let mut expired = Vec::new();
    let mut renewal_failures: Vec<(String, String)> = Vec::new();
    let mut renewed_pairs: Vec<RenewedPair> = Vec::new();
    let mut unsaved: Vec<(String, String)> = Vec::new();
    let mut rejected: Vec<RosterCredential> = Vec::new();
    let mut active_email: Option<String> = None;
    let mut verified_active_email: Option<String> = None;
    let mut seen_tokens: Vec<&str> = Vec::new();

    // The CLI credential first: by the time a retained seat is considered,
    // the verified active email is known when the profile answered.
    let mut ordered: Vec<&RosterCredential> = credentials.iter().filter(|c| c.is_cli).collect();
    ordered.extend(credentials.iter().filter(|c| !c.is_cli));

    for original in ordered {
        if seen_tokens.contains(&original.access_token.as_str()) {
            continue;
        }
        seen_tokens.push(&original.access_token);
        let mut credential = original.clone();
        if credential.is_cli {
            active_email = credential.email_hint.clone();
        }

        let active_seat = verified_active_email.clone();
        let mut renewed_this_cycle = false;

        // One renewal per seat per cycle, either ahead of expiry or after a
        // 401 below. The closure is a fn rather than a closure capturing
        // loop state, so the borrow checker stays simple.
        let mut try_renew = |cred: &mut RosterCredential, active: Option<&str>| -> bool {
            if renewed_this_cycle || !renewal_can_attempt(&cred.as_seat(), active) {
                return false;
            }
            if let Some(email) = cred
                .email_hint
                .as_ref()
                .filter(|e| held.iter().any(|h| h.eq_ignore_ascii_case(e)))
            {
                renewed_this_cycle = true;
                renewal_failures.push((email.clone(), HELD_NOTE.to_string()));
                return false;
            }
            renewed_this_cycle = true;
            let _unbroken = crate::unbroken();
            match renew(cred) {
                RenewReply::Renewed {
                    access_token,
                    refresh_token,
                    scopes,
                    expires_at_unix,
                } => {
                    let pair = RenewedPair {
                        service: cred.service.clone(),
                        email_hint: cred.email_hint.clone(),
                        previous_access_token: cred.access_token.clone(),
                        new_access_token: access_token.clone(),
                        new_refresh_token: refresh_token.clone(),
                        new_scopes: scopes.clone(),
                        expires_at_unix,
                        subscription_type: cred.subscription_type.clone(),
                        rate_limit_tier: cred.rate_limit_tier.clone(),
                    };
                    if let Some(why) = save(&pair) {
                        unsaved.push((pair.service.clone(), why));
                    }
                    renewed_pairs.push(pair);
                    cred.access_token = access_token;
                    cred.refresh_token = Some(refresh_token);
                    cred.scopes = scopes;
                    cred.expires_at_unix = Some(expires_at_unix);
                    true
                }
                RenewReply::Rejected(message) => {
                    rejected.push(cred.clone());
                    if let Some(email) = &cred.email_hint {
                        renewal_failures.push((email.clone(), format!("token renewal refused: {message}")));
                    }
                    false
                }
                RenewReply::Unavailable(message) => {
                    if let Some(email) = &cred.email_hint {
                        renewal_failures.push((email.clone(), format!("token renewal failed: {message}")));
                    }
                    false
                }
            }
        };

        if renewal_decision(&credential.as_seat(), active_seat.as_deref(), now_unix)
            == RenewalDecision::Due
        {
            // A failed early renewal is not fatal while the current token
            // still works: the fetch below runs with it and the next cycle
            // tries again.
            let _ = try_renew(&mut credential, active_seat.as_deref());
        }
        if credential.is_expired(now_unix) {
            expired.push(credential);
            continue;
        }

        let mut attempt = credential.clone();
        loop {
            match fetch(&attempt) {
                Ok((email, usage)) => {
                    if attempt.is_cli {
                        active_email = Some(email.clone());
                        verified_active_email = Some(email.clone());
                    }
                    successes.push(Success {
                        credential: attempt.clone(),
                        email,
                        usage,
                    });
                    break;
                }
                Err(err) => {
                    if err.expired {
                        // The server refused a token Tower thought was valid.
                        // One renewal and one more fetch; a second refusal is
                        // a real needs-login.
                        if try_renew(&mut credential, verified_active_email.as_deref())
                            && !credential.is_expired(now_unix)
                        {
                            attempt = credential.clone();
                            continue;
                        }
                        expired.push(credential.clone());
                        break;
                    }
                    let resolved = err.email.clone().or_else(|| attempt.email_hint.clone());
                    failures.push(Failure {
                        credential: attempt.clone(),
                        email: err.email.clone(),
                        message: err.message,
                    });
                    if attempt.is_cli {
                        active_email = resolved.clone();
                        if let Some(e) = err.email {
                            verified_active_email = Some(e);
                        }
                    }
                    break;
                }
            }
        }
    }

    Observation {
        successes,
        failures,
        expired,
        active_email,
        verified_active_email,
        renewal_failures,
        renewed: renewed_pairs,
        unsaved,
        rejected,
    }
}

pub const HELD_NOTE: &str = "renewal held: the Swift app may still use this seat's refresh token; `tower-rs switch-final` lets this app renew it";

/// Reconcile the roster rows against one observation. Every Claude row first
/// reads needs-login (an inactive account has no fetchable token), then the
/// more current states overlay in order: unreadable items, expired, failures,
/// and finally successes, which clear the status only for the account fetched.
pub fn apply(observation: &Observation, accounts: &mut std::collections::HashMap<String, AccountSnapshot>, now: AppleTime) {
    for row in accounts.values_mut() {
        if row.kind() == tower_core::Provider::Claude {
            row.last_error = Some("needs login".to_string());
        }
    }
    apply_observed(observation, accounts, now);
}

/// Update only rows the walk actually saw when the retained list failed.
pub(super) fn apply_observed(observation: &Observation, accounts: &mut std::collections::HashMap<String, AccountSnapshot>, now: AppleTime) {
    for cred in &observation.expired {
        let Some(email) = cred.email_hint.as_deref().filter(|e| !e.is_empty()) else { continue };
        let mut snap = accounts.get(email).cloned().unwrap_or_else(|| blank_row(email, &cred.subscription_type));
        // A stale access token is not a reason to discard the last capture;
        // when Tower tried to renew first, the row says why that did not work.
        let renewal_note = observation
            .renewal_failures
            .iter()
            .find(|(e, _)| e == email)
            .map(|(_, m)| m.clone());
        snap.last_error = Some(match renewal_note {
            Some(note) => format!("needs login: {note}"),
            None => "needs login".to_string(),
        });
        accounts.insert(email.to_string(), snap);
    }
    for failure in &observation.failures {
        let Some(email) = failure
            .email
            .as_deref()
            .or(failure.credential.email_hint.as_deref())
            .filter(|e| !e.is_empty())
        else { continue };
        let mut snap = accounts.get(email).cloned().unwrap_or_else(|| blank_row(email, &failure.credential.subscription_type));
        snap.last_error = Some(failure.message.clone());
        accounts.insert(email.to_string(), snap);
    }
    for success in &observation.successes {
        let email = success.email.clone();
        let mut snap = accounts.get(&email).cloned().unwrap_or_else(|| blank_row(&email, &success.credential.subscription_type));
        tower_providers::fold::apply_claude_usage(
            &mut snap,
            &success.usage,
            &success.credential.subscription_type,
            success.credential.rate_limit_tier.as_deref(),
            now,
        );
        accounts.insert(email, snap);
    }
}

fn blank_row(email: &str, plan: &str) -> AccountSnapshot {
    let mut snap = crate::blank_snapshot_pub(email);
    snap.nickname = email.split('@').next().unwrap_or(email).chars().take(6).collect();
    snap.plan = if plan.is_empty() { "?".to_string() } else { plan.to_string() };
    snap
}

// MARK: Keychain glue

/// The seat payload is a binary property list written by Swift's
/// PropertyListEncoder: email, accessToken, expiresAt (a plist DATE, seconds
/// since the 2001 reference), subscriptionType, rateLimitTier, generation,
/// observationTicket, and since #58 refreshToken and scopes. Items written
/// before renewal existed simply cannot renew until the next login rewrites
/// them. Decoded through the generic tree so unknown future fields never
/// break a read.
pub fn decode_seat_payload(data: &[u8]) -> Option<RosterCredential> {
    let value = plist::Value::from_reader(std::io::Cursor::new(data)).ok()?;
    let dict = value.as_dictionary()?;
    let get = |key: &str| dict.get(key);
    let email = get("email")?.as_string()?;
    let access_token = get("accessToken")?.as_string()?.to_string();
    if access_token.is_empty() {
        return None;
    }
    // plist dates wrap a SystemTime; unix seconds are what the renewal
    // arithmetic wants.
    let expires_at_unix = get("expiresAt").and_then(|v| {
        v.as_date().and_then(|d| {
            let st: std::time::SystemTime = d.into();
            st.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs_f64())
        })
    });
    let scopes = get("scopes")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_string().map(str::to_string)).collect())
        .unwrap_or_default();
    Some(RosterCredential {
        service: format!("{}{email}", tower_providers::claude::OWNED_SERVICE_PREFIX),
        access_token,
        subscription_type: get("subscriptionType")
            .and_then(|v| v.as_string())
            .unwrap_or("?")
            .to_string(),
        rate_limit_tier: get("rateLimitTier").and_then(|v| v.as_string()).map(str::to_string),
        expires_at_unix,
        email_hint: Some(email.to_string()),
        refresh_token: get("refreshToken").and_then(|v| v.as_string()).map(str::to_string),
        scopes,
        is_cli: false,
    })
}

/// The seat in one keychain item, if it is exactly the one the item names, service
/// and account, letter for letter. The renewal hold goes by the name, a renewal by the
/// content, and the save by the service: where they differ a token would be spent and
/// then have nowhere to go.
pub fn seat_in(item: &tower_keychain::seats::SeatRecord) -> Option<RosterCredential> {
    decode_seat_payload(&item.data)
        .filter(|seat| seat.email_hint.as_deref() == Some(&item.account) && seat.service == item.service)
}

/// Rewrite one seat payload after a renewal, preserving the metadata the
/// vault written items carry. Reads the existing payload first so generation
/// and observationTicket survive; a payload that no longer decodes is left
/// alone rather than rewritten wrong.
pub fn encode_renewed_payload(existing: &[u8], pair: &RenewedPair) -> Option<Vec<u8>> {
    let value = plist::Value::from_reader(std::io::Cursor::new(existing)).ok()?;
    let dict = value.as_dictionary()?;
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in dict {
        out.insert(k.clone(), v.clone());
    }
    let expires_time = std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(pair.expires_at_unix.max(0.0));
    out.insert("accessToken".to_string(), plist::Value::String(pair.new_access_token.clone()));
    out.insert(
        "expiresAt".to_string(),
        plist::Value::Date(plist::Date::from(expires_time)),
    );
    out.insert("refreshToken".to_string(), plist::Value::String(pair.new_refresh_token.clone()));
    if !pair.new_scopes.is_empty() {
        out.insert(
            "scopes".to_string(),
            plist::Value::Array(pair.new_scopes.iter().map(|s| plist::Value::String(s.clone())).collect()),
        );
    }
    let mut buf = Vec::new();
    plist::Value::Dictionary(out.into_iter().collect())
        .to_writer_binary(&mut buf)
        .ok()?;
    Some(buf)
}

/// A refused refresh token is dead: it is dropped from the payload so the
/// loop stops presenting it, while the access token stays for whatever life
/// it has left.
pub fn encode_dropped_refresh(existing: &[u8]) -> Option<Vec<u8>> {
    let value = plist::Value::from_reader(std::io::Cursor::new(existing)).ok()?;
    let dict = value.as_dictionary()?;
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in dict {
        if k != "refreshToken" {
            out.insert(k.clone(), v.clone());
        }
    }
    let mut buf = Vec::new();
    plist::Value::Dictionary(out.into_iter().collect())
        .to_writer_binary(&mut buf)
        .ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_providers::claude::{UsageResponse, UsageWindow};

    const NOW: f64 = 1_785_000_000.0;

    fn cli_cred(email: &str, token: &str) -> RosterCredential {
        RosterCredential {
            service: "Claude Code-credentials".to_string(),
            access_token: token.to_string(),
            subscription_type: "max".to_string(),
            rate_limit_tier: None,
            expires_at_unix: Some(NOW + 3600.0),
            email_hint: Some(email.to_string()),
            refresh_token: None,
            scopes: vec![],
            is_cli: true,
        }
    }

    fn seat_cred(email: &str, token: &str, expires: f64) -> RosterCredential {
        RosterCredential {
            service: format!("Tower-seat-{email}"),
            access_token: token.to_string(),
            subscription_type: "pro".to_string(),
            rate_limit_tier: None,
            expires_at_unix: Some(expires),
            email_hint: Some(email.to_string()),
            refresh_token: Some("rt".to_string()),
            scopes: vec![],
            is_cli: false,
        }
    }

    fn usage_ok(email: &str) -> FetchResult {
        Ok((
            email.to_string(),
            UsageResponse {
                five_hour: Some(UsageWindow { utilization: Some(10.0), resets_at: None }),
                seven_day: None,
                seven_day_opus: None,
                seven_day_sonnet: None,
                limits: None,
            },
        ))
    }

    #[test]
    fn duplicate_tokens_never_fetch_twice() {
        let creds = vec![
            cli_cred("a@x.com", "same"),
            seat_cred("a@x.com", "same", NOW + 3600.0),
        ];
        let count = std::cell::Cell::new(0);
        let obs = collect(
            &creds,
            NOW,
            &|_cred| {
                count.set(count.get() + 1);
                usage_ok("a@x.com")
            },
            &|_| RenewReply::Unavailable("no".into()),
        );
        assert_eq!(count.get(), 1, "the second identical token is skipped");
        assert_eq!(obs.successes.len(), 1);
    }

    #[test]
    fn cli_fetch_runs_first_so_active_is_verified() {
        // The seat shares the CLI's email: it must read activeSeat and never renew.
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("live@x.com", "seat-token", NOW + 60.0),
        ];
        let renew_calls = std::cell::Cell::new(0);
        let obs = collect(
            &creds,
            NOW,
            &|_cred| usage_ok("live@x.com"),
            &|_| {
                renew_calls.set(renew_calls.get() + 1);
                RenewReply::Unavailable("no".into())
            },
        );
        assert_eq!(renew_calls.get(), 0, "the active seat is never renewed");
        assert_eq!(obs.verified_active_email.as_deref(), Some("live@x.com"));
    }

    #[test]
    fn unverified_active_fails_closed_no_seat_renews() {
        // The CLI fetch fails without naming the account: verified stays None,
        // so the due seat must NOT renew even though it is inside its lead.
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("other@x.com", "seat-token", NOW + 60.0),
        ];
        let renew_calls = std::cell::Cell::new(0);
        collect(
            &creds,
            NOW,
            &|cred| {
                if cred.is_cli {
                    Err(FetchError { message: "HTTP 500".into(), email: None, expired: false })
                } else {
                    usage_ok("other@x.com")
                }
            },
            &|_| {
                renew_calls.set(renew_calls.get() + 1);
                RenewReply::Unavailable("no".into())
            },
        );
        assert_eq!(renew_calls.get(), 0, "possiblyActive fails closed");
    }

    #[test]
    fn due_seat_renews_before_fetching() {
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("other@x.com", "seat-token", NOW + 60.0),
        ];
        let obs = collect(
            &creds,
            NOW,
            &|_cred| usage_ok("x@x.com"),
            &|_| RenewReply::Renewed {
                access_token: "fresh-token".into(),
                refresh_token: "rt2".into(),
                scopes: vec![],
                expires_at_unix: NOW + 28_800.0,
            },
        );
        assert_eq!(obs.renewed.len(), 1);
        assert_eq!(obs.renewed[0].previous_access_token, "seat-token");
        assert_eq!(obs.renewed[0].new_access_token, "fresh-token");
    }

    /// A renewed pair lives only in this process until it is saved, so nothing,
    /// not even the same seat's own reading, comes before the save.
    #[test]
    fn a_renewed_seat_is_saved_before_anything_else_happens() {
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("one@x.com", "one-old", NOW - 60.0),
            seat_cred("two@x.com", "two-old", NOW - 60.0),
        ];
        let log = std::cell::RefCell::new(Vec::new());
        let obs = collect_holding(
            &creds,
            NOW,
            &|c| {
                log.borrow_mut().push(format!("read {}", c.access_token));
                usage_ok(c.email_hint.as_deref().unwrap())
            },
            &|c| {
                log.borrow_mut().push(format!("renew {}", c.access_token));
                RenewReply::Renewed {
                    access_token: c.access_token.replace("old", "new"),
                    refresh_token: "r".into(),
                    scopes: vec![],
                    expires_at_unix: NOW + 28_800.0,
                }
            },
            &|pair| {
                log.borrow_mut().push(format!("save {}", pair.new_access_token));
                (pair.new_access_token == "two-new").then(|| "no".to_string())
            },
            &[],
        );
        assert_eq!(
            *log.borrow(),
            ["read cli-token", "renew one-old", "save one-new", "read one-new", "renew two-old", "save two-new", "read two-new"]
        );
        assert_eq!(obs.renewed.len(), 2);
        assert_eq!(obs.unsaved, [(creds[2].service.clone(), "no".to_string())]);
    }

    #[test]
    fn a_held_seat_is_never_renewed_and_says_why() {
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("other@x.com", "seat-token", NOW - 60.0),
        ];
        let obs = collect_holding(
            &creds,
            NOW,
            &|_cred| usage_ok("live@x.com"),
            &|_| panic!("a held seat's refresh token was spent"),
            &|_| panic!("nothing to save"),
            &["OTHER@x.com".to_string()],
        );
        assert!(obs.renewed.is_empty());
        assert_eq!(obs.expired.len(), 1);
        let mut rows = std::collections::HashMap::new();
        apply(&obs, &mut rows, NOW);
        assert!(rows["other@x.com"].last_error.as_deref().unwrap().contains("switch-final"));
    }

    #[test]
    fn server_401_earns_one_renewal_and_one_retry() {
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("other@x.com", "seat-token", NOW + 3600.0),
        ];
        let fetches = std::cell::Cell::new(0);
        let obs = collect(
            &creds,
            NOW,
            &|cred| {
                if cred.is_cli {
                    return usage_ok("live@x.com");
                }
                fetches.set(fetches.get() + 1);
                if cred.access_token == "seat-token" {
                    Err(FetchError { message: "expired".into(), email: None, expired: true })
                } else {
                    usage_ok("other@x.com")
                }
            },
            &|_| RenewReply::Renewed {
                access_token: "fresh-token".into(),
                refresh_token: "rt2".into(),
                scopes: vec![],
                expires_at_unix: NOW + 28_800.0,
            },
        );
        assert_eq!(fetches.get(), 2, "first refusal plus the retry");
        assert_eq!(obs.successes.len(), 2, "the retry captured the seat");
        assert!(obs.expired.is_empty());
    }

    #[test]
    fn second_refusal_is_a_real_needs_login() {
        let creds = vec![
            cli_cred("live@x.com", "cli-token"),
            seat_cred("other@x.com", "seat-token", NOW + 3600.0),
        ];
        let obs = collect(
            &creds,
            NOW,
            &|cred| {
                if cred.is_cli {
                    usage_ok("live@x.com")
                } else {
                    Err(FetchError { message: "expired".into(), email: None, expired: true })
                }
            },
            &|_| RenewReply::Renewed {
                access_token: "fresh-token".into(),
                refresh_token: "rt2".into(),
                scopes: vec![],
                expires_at_unix: NOW + 28_800.0,
            },
        );
        assert_eq!(obs.expired.len(), 1, "the retry refused again: needs login");
        assert_eq!(obs.successes.len(), 1, "only the CLI captured");
    }

    fn fixture_payload() -> Vec<u8> {
        // What Swift's PropertyListEncoder writes: binary plist, plist DATE
        // for expiresAt, snake-free camelCase keys, metadata intact.
        let mut dict = plist::Dictionary::new();
        dict.insert("email".into(), plist::Value::String("seat@x.com".into()));
        dict.insert("accessToken".into(), plist::Value::String("old-token".into()));
        let expires = std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(NOW + 28_800.0);
        dict.insert("expiresAt".into(), plist::Value::Date(plist::Date::from(expires)));
        dict.insert("subscriptionType".into(), plist::Value::String("pro".into()));
        dict.insert("generation".into(), plist::Value::Integer(3.into()));
        dict.insert("observationTicket".into(), plist::Value::Integer(7.into()));
        dict.insert("refreshToken".into(), plist::Value::String("rt-old".into()));
        dict.insert(
            "scopes".into(),
            plist::Value::Array(vec![plist::Value::String("user:profile".into())]),
        );
        let mut buf = Vec::new();
        plist::Value::Dictionary(dict).to_writer_binary(&mut buf).unwrap();
        buf
    }

    #[test]
    fn decodes_swift_generated_golden_bytes() {
        // The parity test that ends the circular one: these bytes were written
        // by Swift's actual PropertyListEncoder on a real ClaudeSeatPayload
        // shape (scripts/gen-seat-fixture.swift regenerates them). If the
        // encoder's output ever drifts from what this decoder expects, this
        // test fails before a renewed pair is written in a format the Swift
        // app cannot read back.
        let bytes = include_bytes!("../../../tests/fixtures/swift-generated/seat-payload.bin");
        let cred = decode_seat_payload(bytes).expect("swift-written bytes decode");
        assert_eq!(cred.access_token, "old-token");
        assert_eq!(cred.email_hint.as_deref(), Some("seat@example.com"));
        assert_eq!(cred.subscription_type, "pro");
        assert_eq!(cred.refresh_token.as_deref(), Some("rt-old"));
        assert_eq!(cred.scopes, vec!["user:profile".to_string()]);
        let exp = cred.expires_at_unix.expect("expiry decoded");
        assert!((exp - (NOW + 28_800.0)).abs() < 2.0, "unix seconds within slop: {exp}");
    }

    #[test]
    fn rust_written_payload_decodes_in_the_same_shape() {
        // Rust writes, Rust reads back: the rewrite path must produce bytes
        // its own decoder accepts, or persistence corrupts the item silently.
        let bytes = fixture_payload();
        let pair = RenewedPair {
            service: "Tower-seat-seat@x.com".into(),
            email_hint: Some("seat@x.com".into()),
            previous_access_token: "old-token".into(),
            new_access_token: "new-token".into(),
            new_refresh_token: "rt-new".into(),
            new_scopes: vec!["user:profile".into()],
            expires_at_unix: NOW + 57_600.0,
            subscription_type: "pro".into(),
            rate_limit_tier: None,
        };
        let rewritten = encode_renewed_payload(&bytes, &pair).expect("encodes");
        assert!(decode_seat_payload(&rewritten).is_some());
    }

    #[test]
    fn seat_payload_round_trips_through_binary_plist() {
        let bytes = fixture_payload();
        let cred = decode_seat_payload(&bytes).expect("decodes");
        assert_eq!(cred.access_token, "old-token");
        assert_eq!(cred.email_hint.as_deref(), Some("seat@x.com"));
        assert_eq!(cred.subscription_type, "pro");
        assert_eq!(cred.refresh_token.as_deref(), Some("rt-old"));
        assert_eq!(cred.scopes, vec!["user:profile".to_string()]);
        let exp = cred.expires_at_unix.expect("expiry decoded");
        assert!((exp - (NOW + 28_800.0)).abs() < 2.0, "unix seconds within slop: {exp}");
        assert!(!cred.is_cli);
        assert!(cred.service.starts_with(tower_providers::claude::OWNED_SERVICE_PREFIX));
    }

    #[test]
    fn renewed_payload_replaces_pair_and_keeps_metadata() {
        let bytes = fixture_payload();
        let pair = RenewedPair {
            service: "Tower-seat-seat@x.com".into(),
            email_hint: Some("seat@x.com".into()),
            previous_access_token: "old-token".into(),
            new_access_token: "new-token".into(),
            new_refresh_token: "rt-new".into(),
            new_scopes: vec!["user:profile".into()],
            expires_at_unix: NOW + 57_600.0,
            subscription_type: "pro".into(),
            rate_limit_tier: None,
        };
        let rewritten = encode_renewed_payload(&bytes, &pair).expect("encodes");
        let cred = decode_seat_payload(&rewritten).expect("still decodes");
        assert_eq!(cred.access_token, "new-token");
        assert_eq!(cred.refresh_token.as_deref(), Some("rt-new"));
        let exp = cred.expires_at_unix.expect("expiry decoded");
        assert!((exp - (NOW + 57_600.0)).abs() < 2.0);
        // Metadata the vault carries survives the rewrite.
        let tree = plist::Value::from_reader(std::io::Cursor::new(&rewritten)).unwrap();
        let dict = tree.as_dictionary().unwrap();
        assert_eq!(dict.get("generation").and_then(|v| v.as_signed_integer()), Some(3));
        assert_eq!(dict.get("observationTicket").and_then(|v| v.as_signed_integer()), Some(7));
    }

    #[test]
    fn dropped_refresh_keeps_the_access_token() {
        let bytes = fixture_payload();
        let rewritten = encode_dropped_refresh(&bytes).expect("encodes");
        let cred = decode_seat_payload(&rewritten).expect("still decodes");
        assert_eq!(cred.access_token, "old-token", "the access token stays for its remaining life");
        assert_eq!(cred.refresh_token, None, "the dead refresh token is gone");
    }

    #[test]
    fn garbage_bytes_decode_to_none_not_a_row() {
        assert!(decode_seat_payload(b"not a plist").is_none());
        assert!(decode_seat_payload(b"").is_none());
        assert!(encode_dropped_refresh(b"not a plist").is_none());
    }

    #[test]
    fn apply_reconciles_needs_login_then_success_clears() {
        let creds = vec![cli_cred("live@x.com", "cli-token")];
        let obs = collect(
            &creds,
            NOW,
            &|_c| usage_ok("live@x.com"),
            &|_| RenewReply::Unavailable("no".into()),
        );
        let mut accounts = std::collections::HashMap::new();
        let mut stale = crate::blank_snapshot_pub("gone@x.com");
        stale.last_error = None;
        accounts.insert("gone@x.com".to_string(), stale);
        apply(&obs, &mut accounts, 0.0);
        assert_eq!(
            accounts.get("gone@x.com").unwrap().last_error.as_deref(),
            Some("needs login"),
            "an inactive account has no fetchable token"
        );
        assert_eq!(
            accounts.get("live@x.com").unwrap().last_error, None,
            "a successful observation clears only its own row"
        );
    }
}
