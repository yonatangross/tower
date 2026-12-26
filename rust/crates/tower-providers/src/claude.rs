//! The Claude usage probe.
//!
//! ⚠️ UNDOCUMENTED ENDPOINTS: `api.anthropic.com/api/oauth/usage` and
//! `/api/oauth/profile` are the same ones Claude Code itself calls. They are not
//! published API surface and can drift without notice; the parse layer is narrow
//! and the shape logger exists to find where a window moved when it does.
//!
//! Wire shape verified live 2026-07-24 (Core.swift header note).

use serde::Deserialize;
use tower_core::AppleTime;

pub const HOST: &str = "https://api.anthropic.com";
pub const USER_AGENT: &str = "Tower/0.1 (usage monitor)";
pub const TIMEOUT_SECS: u64 = 20;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct UsageWindow {
    pub utilization: Option<f64>,
    pub resets_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ModelRef {
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct LimitScope {
    pub model: Option<ModelRef>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct LimitEntry {
    pub kind: Option<String>,
    pub group: Option<String>,
    pub percent: Option<f64>,
    pub severity: Option<String>,
    pub resets_at: Option<String>,
    pub is_active: Option<bool>,
    pub scope: Option<LimitScope>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct UsageResponse {
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
    pub seven_day_opus: Option<UsageWindow>,
    pub seven_day_sonnet: Option<UsageWindow>,
    pub limits: Option<Vec<LimitEntry>>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ProfileResponse {
    pub account: Option<ProfileAccount>,
    pub email_address: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ProfileAccount {
    pub email_address: Option<String>,
    pub email: Option<String>,
}

impl ProfileResponse {
    pub fn resolved_email(&self) -> Option<&str> {
        self.account
            .as_ref()
            .and_then(|a| a.email_address.as_deref().or(a.email.as_deref()))
            .or(self.email_address.as_deref())
    }
}

/// Values look like "2026-07-24T23:10:00.499475+00:00" (6 fractional digits).
/// Returns Apple-time seconds (since 2001-01-01), the store's epoch.
///
/// Strict: the exact separators, a real date and time, and an offset. Anything
/// else is None, because a time read wrong is worse than a time not read. A leap
/// second is refused too: no provider sends one, and Unix time has no place for it.
pub fn parse_iso_date(s: &str) -> Option<AppleTime> {
    let bytes = s.as_bytes();
    let head = bytes.get(..19)?;
    let shape = head.iter().enumerate().all(|(i, b)| match i {
        4 | 7 => *b == b'-',
        10 => *b == b'T',
        13 | 16 => *b == b':',
        _ => b.is_ascii_digit(),
    });
    if !shape {
        return None;
    }
    let number = |digits: &[u8]| digits.iter().fold(0i64, |n, d| n * 10 + i64::from(d - b'0'));
    let (year, month, day) = (number(&head[..4]), number(&head[5..7]) as u32, number(&head[8..10]) as u32);
    let (hour, min, sec) = (number(&head[11..13]), number(&head[14..16]), number(&head[17..19]));
    // 31 February is no date: the arithmetic below would read it as 3 March.
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let last_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=last_day).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }

    let mut zone = &bytes[19..];
    if let Some(fraction) = zone.strip_prefix(b".") {
        // Below the resolution Tower cares about: it has to be digits, not count.
        let digits = fraction.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        zone = &fraction[digits..];
    }
    let offset = match *zone {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] if [h1, h2, m1, m2].iter().all(u8::is_ascii_digit) => {
            let (hours, minutes) = (number(&[h1, h2]), number(&[m1, m2]));
            if hours > 23 || minutes > 59 {
                return None;
            }
            (hours * 3600 + minutes * 60) * if sign == b'+' { 1 } else { -1 }
        }
        _ => return None,
    };
    let unix = days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec - offset;
    Some(unix as f64 - tower_core::APPLE_EPOCH_OFFSET)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((m as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The SHAPE of a provider reply, for finding where a window lives when the
/// decoder misses it. Names top-level keys and each limits[] entry's kind/group
/// labels and keys. Never carries a number, a date, a token or any other value,
/// so it is safe to log in public.
pub fn describe_shape(data: &[u8]) -> Option<String> {
    let top: serde_json::Value = serde_json::from_slice(data).ok()?;
    let object = top.as_object()?;
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort();
    let mut out = format!("keys={}", keys.join(","));
    let Some(limits) = object.get("limits") else {
        return Some(out);
    };
    let Some(entries) = limits.as_array() else {
        return Some(format!("{out}; limits=<not a list>"));
    };
    let parts: Vec<String> = entries
        .iter()
        .map(|entry| {
            let Some(fields) = entry.as_object() else {
                return "<not an object>".to_string();
            };
            let mut fkeys: Vec<&str> = fields.keys().map(String::as_str).collect();
            fkeys.sort();
            format!(
                "{}/{}{{{}}}",
                label(fields.get("kind")),
                label(fields.get("group")),
                fkeys.join(",")
            )
        })
        .collect();
    out += &format!("; limits=[{}]", parts.join(", "));
    Some(out)
}

const LABEL_LIMIT: usize = 32;

fn label(value: Option<&serde_json::Value>) -> String {
    match value {
        None | Some(serde_json::Value::Null) => "<none>".to_string(),
        Some(serde_json::Value::String(text)) => text.chars().take(LABEL_LIMIT).collect(),
        Some(serde_json::Value::Bool(_)) => "<bool>".to_string(),
        Some(serde_json::Value::Number(_)) => "<number>".to_string(),
        Some(_) => "<object>".to_string(),
    }
}

/// Keep only protocol-shaped top-level names. In particular, never walk maps
/// keyed by an account, include values or capture the body of an error.
pub fn unknown_usage_fields(data: &[u8]) -> Vec<String> {
    let Ok(serde_json::Value::Object(fields)) = serde_json::from_slice(data) else {
        return Vec::new();
    };
    fields.keys().filter(|name| {
        !matches!(name.as_str(), "five_hour" | "seven_day" | "seven_day_opus" | "seven_day_sonnet" | "limits")
            && name.len() <= 64
            && name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }).take(128).cloned().collect()
}

#[test]
fn free_reset_diagnostics_only_collect_unknown_field_names() {
    let input = br#"{"five_hour":{},"limits":[],"reset_bank":{"private":42},"fake@example.test":"secret","otherFlag":true}"#;
    assert_eq!(unknown_usage_fields(input), ["otherFlag","reset_bank"]);
    assert!(unknown_usage_fields(b"broken").is_empty());
}

pub fn parse_usage(data: &[u8]) -> Result<UsageResponse, serde_json::Error> {
    serde_json::from_slice(data)
}

pub fn parse_profile(data: &[u8]) -> Result<ProfileResponse, serde_json::Error> {
    serde_json::from_slice(data)
}

/// One GET against the usage host. The network shell is deliberately thin: all
/// interpretation lives in the pure parsers above so tests never need a socket.
pub fn get(path: &str, token: &str) -> Result<Vec<u8>, String> {
    let url = format!("{HOST}{path}");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(TIMEOUT_SECS)))
        .user_agent(USER_AGENT)
        .build()
        .into();
    let mut resp = agent
        .get(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|e| format!("HTTP error for {path}: {e}"))?;
    if !(200..300).contains(&resp.status().as_u16()) {
        return Err(format!("HTTP {} for {path}", resp.status().as_u16()));
    }
    resp.body_mut()
        .read_to_vec()
        .map_err(|e| format!("cannot read body for {path}: {e}"))
}

pub fn usage(token: &str) -> Result<(UsageResponse, Vec<u8>), String> {
    let data = get("/api/oauth/usage", token)?;
    let parsed = parse_usage(&data).map_err(|e| format!("cannot decode usage: {e}"))?;
    Ok((parsed, data))
}

/// The email bound to a token never changes, and Tower polls on a timer plus
/// every menu open, so re-resolving identity each cycle would double request
/// volume against the very token the live Claude Code session depends on. The
/// caller owns the cache keyed by token; a rotation misses and re-resolves.
pub fn email(token: &str) -> Result<Option<String>, String> {
    let data = get("/api/oauth/profile", token)?;
    let parsed = parse_profile(&data).map_err(|e| format!("cannot decode profile: {e}"))?;
    Ok(parsed.resolved_email().map(str::to_string))
}

// MARK: Seat renewal (#58)

/// The renewal step the refresh loop runs before a retained seat's access
/// token dies, plus the one retry it gets when the usage endpoint refuses a
/// token early. Endpoint, body and client id are what Claude Code itself
/// sends: POST platform.claude.com/v1/oauth/token with a refresh_token grant.
///
/// The one seat Tower never renews is the active login: Claude Code renews
/// that pair itself, and presenting the same refresh token from two processes
/// could rotate it out from under the CLI. Everything the CLI no longer holds
/// is Tower's to keep alive.
pub const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
pub const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
/// Renew this long before expiry. The poll runs every 300s, so a 30-minute
/// lead gives about six cycles for a renewal to land before the seat would
/// read needs-login; a failed attempt costs nothing while the token works.
pub const RENEW_LEAD_SECS: f64 = 30.0 * 60.0;
/// Service prefix of Tower-owned seat items; anything else is not Tower's to
/// renew.
pub const OWNED_SERVICE_PREFIX: &str = "Tower-seat-";

/// What one credential is to the renewer. Times are Apple-epoch seconds,
/// matching the store and the keychain payload.
pub struct RenewalSeat {
    pub service: String,
    pub email_hint: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub scopes: Vec<String>,
    pub expires_at_unix: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenewalDecision {
    /// The CLI credential, or a foreign item: not Tower's to renew.
    NotRetained,
    /// The seat the CLI currently holds; Claude Code renews it.
    ActiveSeat,
    /// Tower could not verify which seat the CLI holds, so every retained
    /// seat may be it. Failing closed here is what keeps an unreadable
    /// default item from letting Tower rotate the refresh token under the
    /// live session.
    PossiblyActive,
    /// A retained seat with nothing to present.
    NoRefreshToken,
    /// Renewable, but its access token is good for longer than the lead.
    Fresh,
    /// Renewable and inside the lead, or already expired.
    Due,
}

/// `active_email` is the VERIFIED active login, never the credential's own
/// hint. None means Tower could not establish the active seat at all, which
/// is a refusal, not a pass: nil used to let every seat renew, including the
/// live one.
pub fn renewal_decision(
    seat: &RenewalSeat,
    active_email: Option<&str>,
    now_unix: f64,
) -> RenewalDecision {
    if !seat.service.starts_with(OWNED_SERVICE_PREFIX) {
        return RenewalDecision::NotRetained;
    }
    if let Some(active) = active_email {
        if seat.email_hint.as_deref() == Some(active) {
            return RenewalDecision::ActiveSeat;
        }
    } else {
        return RenewalDecision::PossiblyActive;
    }
    if seat.refresh_token.as_deref().unwrap_or("").is_empty() {
        return RenewalDecision::NoRefreshToken;
    }
    let Some(expires) = seat.expires_at_unix else {
        return RenewalDecision::Due;
    };
    if expires - RENEW_LEAD_SECS <= now_unix {
        RenewalDecision::Due
    } else {
        RenewalDecision::Fresh
    }
}

/// Whether this seat may be renewed at all, ignoring the clock. Used for the
/// retry after a 401, where the server has already decided the token is not
/// good.
pub fn renewal_can_attempt(seat: &RenewalSeat, active_email: Option<&str>) -> bool {
    matches!(
        renewal_decision(seat, active_email, f64::NEG_INFINITY),
        RenewalDecision::Fresh | RenewalDecision::Due
    )
}

/// The server refused the refresh token itself: HTTP 400 whose OAuth error
/// field is invalid_grant, or 401. The token is dead; presenting it again
/// every five minutes would only add noise.
pub struct Rejected(pub String);

/// Anything else: offline, a 5xx, a malformed answer. The token may still be
/// good, so the next cycle tries again.
pub struct RenewUnavailable(pub String);

pub enum RenewalOutcome {
    Renewed {
        access_token: String,
        refresh_token: String,
        scopes: Vec<String>,
        expires_at_unix: f64,
    },
    Rejected(String),
    Unavailable(String),
}

/// The error code as one of RFC 6749's own words. The server's text is never
/// passed on: it ends up on the row and in logs, and could hold anything.
fn known_error(code: &str) -> &'static str {
    const CODES: [&str; 6] = [
        "invalid_request",
        "invalid_client",
        "invalid_grant",
        "unauthorized_client",
        "unsupported_grant_type",
        "invalid_scope",
    ];
    CODES.into_iter().find(|c| *c == code).unwrap_or("unknown error code")
}

/// Parse one token-endpoint answer. Pure so tests never need a socket; the
/// network shell below is the only part that can fail offline.
pub fn parse_token_reply(status: u16, data: &[u8], now_unix: f64, prior_refresh: &str, prior_scopes: &[String]) -> RenewalOutcome {
    if !(200..300).contains(&status) {
        if status == 401 {
            return RenewalOutcome::Rejected("HTTP 401".to_string());
        }
        if status == 400 {
            let code = serde_json::from_slice::<serde_json::Value>(data)
                .ok()
                .and_then(|v| v.get("error")?.as_str().map(known_error))
                .unwrap_or("no error code");
            if code == "invalid_grant" {
                return RenewalOutcome::Rejected(code.to_string());
            }
            return RenewalOutcome::Unavailable(format!("HTTP 400 {code}"));
        }
        return RenewalOutcome::Unavailable(format!("HTTP {status}"));
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(data) else {
        return RenewalOutcome::Unavailable("malformed token response".to_string());
    };
    let access = json.get("access_token").and_then(|v| v.as_str()).unwrap_or("");
    let expires_in = json.get("expires_in").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if access.is_empty() || expires_in <= 0.0 {
        return RenewalOutcome::Unavailable("malformed token response".to_string());
    }
    // A server that does not rotate the refresh token keeps the old one valid.
    let refresh = json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(prior_refresh)
        .to_string();
    let scopes = json
        .get("scope")
        .and_then(|v| v.as_str())
        .map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| prior_scopes.to_vec());
    RenewalOutcome::Renewed {
        access_token: access.to_string(),
        refresh_token: refresh,
        scopes,
        expires_at_unix: now_unix + expires_in,
    }
}

/// One renewal request against the live endpoint.
pub fn renew_seat(seat: &RenewalSeat, now_unix: f64) -> RenewalOutcome {
    let Some(refresh) = seat.refresh_token.as_deref().filter(|s| !s.is_empty()) else {
        return RenewalOutcome::Rejected("no refresh token".to_string());
    };
    let mut body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh,
        "client_id": CLIENT_ID,
    });
    if !seat.scopes.is_empty() {
        body["scope"] = serde_json::Value::String(seat.scopes.join(" "));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .user_agent(USER_AGENT)
        // The 401/400 distinction is the whole point of the renewal verdict:
        // a refused refresh token is dead and dropped, anything else retries.
        // Errors must arrive as responses, not transport failures.
        .http_status_as_error(false)
        .build()
        .into();
    let resp = agent
        .post(TOKEN_URL)
        .header("Content-Type", "application/json")
        .send(body.to_string());
    match resp {
        Err(_) => RenewalOutcome::Unavailable("network error".to_string()),
        Ok(mut r) => {
            let status = r.status().as_u16();
            let data = r.body_mut().read_to_vec().unwrap_or_default();
            parse_token_reply(status, &data, now_unix, refresh, &seat.scopes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USAGE_REPLY: &str = r#"{
        "five_hour": {"utilization": 12.0, "resets_at": "2026-07-25T04:00:00.000000+00:00"},
        "seven_day": {"utilization": 41.5, "resets_at": "2026-07-31T00:00:00.000000+00:00"},
        "seven_day_opus": {"utilization": 3.0, "resets_at": "2026-07-31T00:00:00.000000+00:00"},
        "seven_day_sonnet": null,
        "limits": [
            {"kind": "fable", "group": "model", "percent": 88.0, "severity": "warn",
             "resets_at": "2026-07-28T00:00:00+00:00", "is_active": true,
             "scope": {"model": {"display_name": "Fable"}}}
        ]
    }"#;

    #[test]
    fn parses_live_shape() {
        let usage = parse_usage(USAGE_REPLY.as_bytes()).expect("decodes");
        assert_eq!(usage.five_hour.unwrap().utilization, Some(12.0));
        assert_eq!(usage.seven_day.unwrap().utilization, Some(41.5));
        assert!(usage.seven_day_sonnet.is_none());
        let limits = usage.limits.unwrap();
        assert_eq!(limits[0].kind.as_deref(), Some("fable"));
        assert_eq!(
            limits[0].scope.as_ref().unwrap().model.as_ref().unwrap().display_name.as_deref(),
            Some("Fable")
        );
    }

    /// The row and the log show this text, so it is ours, never the server's.
    #[test]
    fn a_provider_error_is_named_only_from_a_known_list() {
        let said = |body: &str| match parse_token_reply(400, body.as_bytes(), 0.0, "r", &[]) {
            RenewalOutcome::Unavailable(m) | RenewalOutcome::Rejected(m) => m,
            RenewalOutcome::Renewed { .. } => panic!("renewed"),
        };
        for text in ["sk-secret-token", "<b>invalid_request</b>", "invalid_request for someone@example.com", ""] {
            let said = said(&serde_json::json!({"error": text}).to_string());
            assert_eq!(said, "HTTP 400 unknown error code", "passed on: {text}");
        }
        assert_eq!(said(r#"{"error":"invalid_request"}"#), "HTTP 400 invalid_request");
        assert_eq!(said(r#"{"error":"invalid_grant"}"#), "invalid_grant");
        assert_eq!(said("not json"), "HTTP 400 no error code");
    }

    #[test]
    fn a_timestamp_is_exact_or_it_is_none() {
        let accepted: Vec<&str> = [
            "2026/07/24T23:10:00Z",
            "2026-07-24 23:10:00Z",
            "2026-07-24T23.10.00Z",
            "2026-07-24T23:10:00",
            "2026-07-24T23:10:00Zjunk",
            "2026-07-24T23:10:00Z ",
            "2026-07-24T23:10:00+00:00x",
            "2026-07-24T23:10:00+0000",
            "2026-07-24T23:10:00+1:2:3:4",
            "2026-07-24T23:10:00+24:00",
            "2026-07-24T23:10:00+00:60",
            "2026-07-24T23:59:60Z",
            "2026-07-24T23:10:00.Z",
            "2026-07-+4T23:10:00Z",
            "2026-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-07-24T24:00:00Z",
            "2026-07-24T23:10:0\u{e9}Z",
        ]
        .into_iter()
        .filter(|s| parse_iso_date(s).is_some())
        .collect();
        assert!(accepted.is_empty(), "accepted: {accepted:#?}");
        for good in ["2028-02-29T00:00:00Z", "2026-07-24T23:10:00.5Z", "2026-07-24T23:10:00-05:30"] {
            assert!(parse_iso_date(good).is_some(), "refused: {good}");
        }
    }

    #[test]
    fn parses_six_fractional_digits() {
        let t = parse_iso_date("2026-07-24T23:10:00.499475+00:00");
        assert!(t.is_some());
        let z = parse_iso_date("2026-07-24T23:10:00Z");
        assert_eq!(z, t); // same instant, fraction irrelevant
        assert!(parse_iso_date("not-a-date").is_none());
        assert!(parse_iso_date("").is_none());
        // Offset form shifts the instant.
        let plus = parse_iso_date("2026-07-24T23:10:00+02:00").unwrap();
        let utc = parse_iso_date("2026-07-24T21:10:00+00:00").unwrap();
        assert_eq!(plus, utc);
    }

    #[test]
    fn profile_email_resolution_order() {
        let p: ProfileResponse = serde_json::from_str(
            r#"{"account": {"email_address": "a@example.com"}, "email_address": "b@example.com"}"#,
        )
        .unwrap();
        assert_eq!(p.resolved_email(), Some("a@example.com"));
        let p2: ProfileResponse =
            serde_json::from_str(r#"{"email_address": "b@example.com"}"#).unwrap();
        assert_eq!(p2.resolved_email(), Some("b@example.com"));
        let p3: ProfileResponse = serde_json::from_str(r#"{"account": {"email": "c@example.com"}}"#).unwrap();
        assert_eq!(p3.resolved_email(), Some("c@example.com"));
    }

    #[test]
    fn shape_describes_keys_and_labels_not_values() {
        let shape = describe_shape(USAGE_REPLY.as_bytes()).unwrap();
        assert!(shape.contains("keys=five_hour,limits,seven_day,seven_day_opus,seven_day_sonnet"));
        assert!(shape.contains("fable/model{"));
        assert!(!shape.contains("88"), "numbers must never reach the shape");
        assert!(!shape.contains("2026"), "dates must never reach the shape");
    }

    fn seat(service: &str, hint: Option<&str>, refresh: Option<&str>, expires: Option<f64>) -> RenewalSeat {
        RenewalSeat {
            service: service.to_string(),
            email_hint: hint.map(str::to_string),
            access_token: "at".to_string(),
            refresh_token: refresh.map(str::to_string),
            scopes: vec![],
            expires_at_unix: expires,
        }
    }

    const NOW: f64 = 1_785_000_000.0;

    #[test]
    fn decision_matrix_matches_swift() {
        let retained = format!("{OWNED_SERVICE_PREFIX}seat@example.com");
        // Foreign service is never Tower's.
        assert_eq!(
            renewal_decision(&seat("Claude Code-credentials", None, Some("r"), Some(NOW)), Some("a@b.c"), NOW),
            RenewalDecision::NotRetained
        );
        // The verified active seat is Claude Code's own job.
        assert_eq!(
            renewal_decision(&seat(&retained, Some("live@example.com"), Some("r"), Some(NOW)), Some("live@example.com"), NOW),
            RenewalDecision::ActiveSeat
        );
        // No verified active seat: fail closed, renew nothing.
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), Some("r"), Some(NOW)), None, NOW),
            RenewalDecision::PossiblyActive
        );
        // Nothing to present.
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), None, Some(NOW)), Some("a@b.c"), NOW),
            RenewalDecision::NoRefreshToken
        );
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), Some(""), Some(NOW)), Some("a@b.c"), NOW),
            RenewalDecision::NoRefreshToken
        );
        // Outside the lead: fresh. Inside: due. Expired: due.
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), Some("r"), Some(NOW + 3600.0)), Some("a@b.c"), NOW),
            RenewalDecision::Fresh
        );
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), Some("r"), Some(NOW + 60.0)), Some("a@b.c"), NOW),
            RenewalDecision::Due
        );
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), Some("r"), Some(NOW - 5.0)), Some("a@b.c"), NOW),
            RenewalDecision::Due
        );
        // No expiry at all renews: an unreadable expiry is as good as due.
        assert_eq!(
            renewal_decision(&seat(&retained, Some("x@example.com"), Some("r"), None), Some("a@b.c"), NOW),
            RenewalDecision::Due
        );
    }

    #[test]
    fn can_attempt_ignores_the_clock() {
        let retained = format!("{OWNED_SERVICE_PREFIX}seat@example.com");
        let fresh_seat = seat(&retained, Some("x@example.com"), Some("r"), Some(NOW + 86_400.0));
        assert!(renewal_can_attempt(&fresh_seat, Some("a@b.c")));
        let active = seat(&retained, Some("live@example.com"), Some("r"), Some(NOW + 86_400.0));
        assert!(!renewal_can_attempt(&active, Some("live@example.com")));
        assert!(!renewal_can_attempt(&fresh_seat, None), "unverified active fails closed");
    }

    #[test]
    fn token_reply_verdicts() {
        // 401 and invalid_grant are the only death verdicts.
        match parse_token_reply(401, b"{}", NOW, "old", &[]) {
            RenewalOutcome::Rejected(m) => assert_eq!(m, "HTTP 401"),
            _ => panic!("401 must reject"),
        }
        match parse_token_reply(400, br#"{"error": "invalid_grant"}"#, NOW, "old", &[]) {
            RenewalOutcome::Rejected(m) => assert_eq!(m, "invalid_grant"),
            _ => panic!("invalid_grant must reject"),
        }
        // Any other 400 is a hiccup, not a verdict: one bad answer must not
        // drop every seat's refresh token.
        match parse_token_reply(400, br#"{"error": "bad_request"}"#, NOW, "old", &[]) {
            RenewalOutcome::Unavailable(_) => {}
            _ => panic!("other 400 must stay retryable"),
        }
        match parse_token_reply(500, b"", NOW, "old", &[]) {
            RenewalOutcome::Unavailable(_) => {}
            _ => panic!("5xx retries"),
        }
        // A rotating answer replaces both tokens; a non-rotating one keeps the
        // old refresh token valid.
        match parse_token_reply(200, br#"{"access_token": "new", "refresh_token": "r2", "expires_in": 3600}"#, NOW, "old", &[]) {
            RenewalOutcome::Renewed { access_token, refresh_token, expires_at_unix, .. } => {
                assert_eq!(access_token, "new");
                assert_eq!(refresh_token, "r2");
                assert!((expires_at_unix - (NOW + 3600.0)).abs() < 0.5);
            }
            _ => panic!("good reply renews"),
        }
        match parse_token_reply(200, br#"{"access_token": "new", "expires_in": 3600}"#, NOW, "old", &[]) {
            RenewalOutcome::Renewed { refresh_token, .. } => assert_eq!(refresh_token, "old"),
            _ => panic!("missing refresh_token keeps the old one"),
        }
        // Malformed successes are retryable, never fatal.
        match parse_token_reply(200, b"not json", NOW, "old", &[]) {
            RenewalOutcome::Unavailable(_) => {}
            _ => panic!("malformed retries"),
        }
    }
}
