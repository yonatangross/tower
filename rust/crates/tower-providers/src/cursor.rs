//! The Cursor usage probe.
//!
//! Two dashboard pools: `autoPercentUsed` is Cursor Models and `apiPercentUsed`
//! is Other Models. They are separate pools and must stay separate in the row.
//! In particular, `get-aggregated-usage-events.totalCostCents` is the sum of
//! model-rate costs in cents, not a billing charge or either pool's percentage.
//! Dividing it by a plan price produced false readings such as "$2059.10 of
//! $200 used" and 1029.55%.
//!
//! ⚠️ UNDOCUMENTED route, same risk class as the Claude usage endpoint.
//! Measured 2026-11-03 with no credentials: POST answers 401
//! ERROR_NOT_LOGGED_IN (the route exists; a missing one answers 404). The
//! authenticated reply shape is NOT yet verified, so `parse_bearer` reads the
//! pool percentages from the top level or from `planUsage`, and an unknown
//! shape is reported as unavailable, never as zero.
//!
//! The token renewal half of this flow (CursorSignIn, the oauth/token exchange
//! and its Keychain storage) lands with the keychain write path, issue #75.
//! This module covers reading with a token the caller already holds.

use tower_core::AppleTime;

pub const HOST: &str = "https://cursor.com";
pub const BEARER_URL: &str =
    "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage";

/// What the row says when Tower has no Cursor sign-in of its own. It never
/// sends the person to the Cursor app: re-signing there cannot help, because
/// Tower no longer borrows that sign-in.
pub const CONNECT_REASON: &str = "Connect Cursor in Tower: click Connect Cursor on this row. Tower uses its own Cursor sign-in and never the Cursor app's.";
pub const SIGNED_OUT_REASON: &str = "Cursor ended Tower's sign-in. Connect Cursor in Tower again.";

pub fn needs_connect(last_error: Option<&str>) -> bool {
    last_error
        .map(|e| e.contains("Connect Cursor in Tower"))
        .unwrap_or(false)
}

pub fn refused_own_reason(code: u16) -> String {
    format!("Cursor refused Tower's sign-in (HTTP {code}). Connect Cursor in Tower again.")
}

fn valid_pct(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub email: String,
    pub plan: String,
    /// The two dashboard pool readings. They are usage percentages, never money.
    pub cursor_models_pct: Option<f64>,
    pub other_models_pct: Option<f64>,
    /// When the dashboard says the current billing cycle rolls over.
    pub period_resets_at: Option<AppleTime>,
}

impl Reading {
    /// The ranker has one primary field. It can safely rank a Cursor seat only
    /// if both independently-enforced pools were read, and then the tighter
    /// pool wins.
    pub fn binding_pct(&self) -> Option<f64> {
        let cursor = valid_pct(self.cursor_models_pct)?;
        let other = valid_pct(self.other_models_pct)?;
        Some(cursor.max(other))
    }

    pub fn valid_cursor_models_pct(&self) -> Option<f64> {
        valid_pct(self.cursor_models_pct)
    }

    pub fn valid_other_models_pct(&self) -> Option<f64> {
        valid_pct(self.other_models_pct)
    }
}

/// Mirrors the OpenRouter outcome vocabulary deliberately: the panel already
/// knows how to tell absent from refused from unreachable, and a second
/// vocabulary for the same three states would be a second thing to keep straight.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// No Cursor install, or nobody signed in. The section hides.
    NotConfigured,
    /// A refusal Tower cannot attribute to its own sign-in. LOUD: it must never
    /// look like absence or like zero spend.
    Rejected(u16),
    /// Signed in, but the answer did not arrive or did not parse.
    Unavailable,
    /// Tower has no sign-in of its own for Cursor (or Cursor ended it or
    /// refused it). The row says to connect Cursor in Tower; it never points
    /// at the Cursor app.
    ConnectNeeded(String),
    Ok(Reading),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BearerReading {
    pub plan: Option<String>,
    pub cursor_models_pct: Option<f64>,
    pub other_models_pct: Option<f64>,
    pub period_resets_at: Option<AppleTime>,
}

/// Reads a GetCurrentPeriodUsage reply. Returns None when neither pool
/// percentage is present anywhere it looks, so the caller can log the shape
/// instead of rendering 0%.
pub fn parse_bearer(data: &[u8]) -> Option<BearerReading> {
    let top: serde_json::Value = serde_json::from_slice(data).ok()?;
    let top = top.as_object()?;
    let plan = top.get("planUsage").and_then(|p| p.as_object());

    let number = |key: &str| -> Option<f64> {
        for source in [plan, Some(top)].into_iter().flatten() {
            if let Some(n) = source.get(key).and_then(|v| v.as_f64()) {
                return Some(n);
            }
            if let Some(s) = source.get(key).and_then(|v| v.as_str()) {
                if let Ok(d) = s.parse::<f64>() {
                    return Some(d);
                }
            }
        }
        None
    };

    let auto = number("autoPercentUsed");
    let api = number("apiPercentUsed");
    if auto.is_none() && api.is_none() {
        return None;
    }
    let membership = top
        .get("membershipType")
        .and_then(|m| m.as_str())
        .filter(|m| !m.is_empty())
        .map(str::to_string);
    Some(BearerReading {
        plan: membership,
        cursor_models_pct: auto,
        other_models_pct: api,
        period_resets_at: top.get("billingCycleEnd").and_then(cycle_date),
    })
}

/// Connect encodes int64 as a JSON string, so the cycle end can arrive as ISO
/// text, epoch milliseconds in a string, or a bare number.
pub fn cycle_date(value: &serde_json::Value) -> Option<AppleTime> {
    match value {
        serde_json::Value::String(s) => {
            if let Ok(ms) = s.parse::<f64>() {
                return Some(ms / 1000.0 - tower_core::APPLE_EPOCH_OFFSET);
            }
            crate::claude::parse_iso_date(s)
        }
        serde_json::Value::Number(n) => n
            .as_f64()
            .map(|ms| ms / 1000.0 - tower_core::APPLE_EPOCH_OFFSET),
        _ => None,
    }
}

/// The bearer request exactly as the editor sends it: Connect protocol, empty
/// JSON body, 15s budget.
pub fn bearer_request_headers(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("Authorization", format!("Bearer {token}")),
        ("Content-Type", "application/json".to_string()),
        ("Connect-Protocol-Version", "1".to_string()),
        ("User-Agent", crate::claude::USER_AGENT.to_string()),
    ]
}

/// One read with a token the caller already holds. A refusal of Tower's own
/// token means a new sign-in (401/403/307), never "sign in again in Cursor";
/// every other non-2xx is merely unavailable.
pub fn fetch_bearer(token: &str, email: &str, plan_fallback: &str, now: AppleTime) -> Outcome {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .user_agent(crate::claude::USER_AGENT)
        .build()
        .into();
    let mut req = agent.post(BEARER_URL);
    for (name, value) in bearer_request_headers(token) {
        req = req.header(name, &value);
    }
    let mut resp = match req.send("{}") {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) if code == 401 || code == 403 || code == 307 => {
            return Outcome::ConnectNeeded(refused_own_reason(code));
        }
        Err(_) => return Outcome::Unavailable,
    };
    if !(200..300).contains(&resp.status().as_u16()) {
        return Outcome::Unavailable;
    }
    let Ok(data) = resp.body_mut().read_to_vec() else {
        return Outcome::Unavailable;
    };
    let Some(parsed) = parse_bearer(&data) else {
        return Outcome::Unavailable;
    };
    let reset = parsed.period_resets_at.filter(|r| *r > now);
    Outcome::Ok(Reading {
        email: email.to_string(),
        plan: parsed.plan.unwrap_or_else(|| plan_fallback.to_string()),
        cursor_models_pct: parsed.cursor_models_pct,
        other_models_pct: parsed.other_models_pct,
        period_resets_at: reset,
    })
}

// MARK: Tower's own sign-in

/// The keychain item holding Tower's own Cursor tokens (service name matches
/// Swift CursorSignIn). The access token is a 60-day JWT byte-identical to
/// the refresh token and renewed at oauth/token about a week before expiry.
pub const SIGNIN_SERVICE: &str = "ai.yonyon.tower.cursor-signin";
pub const SIGNIN_ACCOUNT: &str = "cursor";
pub const TOKEN_URL: &str = "https://api2.cursor.sh/oauth/token";
pub const CLIENT_ID: &str = "KbZUR41cY7W6zRSdpSUJ7I7mLYBKOCmB";
/// Renew this long before the JWT exp so a Mac that is off around expiry
/// still renews in time.
pub const RENEW_LEAD_SECS: f64 = 7.0 * 86_400.0;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
}

/// Decode a JWT payload segment without verifying the signature: Tower only
/// reads its own token's expiry, a fact the holder already knows.
pub fn jwt_expiry(token: &str) -> Option<AppleTime> {
    let payload = token.split('.').nth(1)?;
    let data = base64url_decode(payload)?;
    let json: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let exp = json.get("exp")?.as_f64()?;
    Some(exp - tower_core::APPLE_EPOCH_OFFSET)
}

/// Minimal base64url decoder; pulling in a crate for fifteen lines buys nothing.
pub fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let table = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };
    let bytes: Vec<u8> = input.bytes().filter(|b| *b != b'=').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc: u32 = 0;
        for b in chunk {
            acc = (acc << 6) | table(*b)?;
        }
        // Right-align: the chunk holds chunk.len() * 6 meaningful bits.
        let bits = chunk.len() * 6;
        let full_bytes = bits / 8;
        let shift_base = bits - full_bytes * 8;
        for i in 0..full_bytes {
            out.push((acc >> (shift_base + (full_bytes - 1 - i) * 8)) as u8);
        }
    }
    Some(out)
}

/// Whether the token must be renewed: inside the lead window of expiry, or
/// the expiry cannot be read at all (a malformed token is as good as expired).
pub fn needs_renewal(tokens: &Tokens, now: AppleTime) -> bool {
    match jwt_expiry(&tokens.access_token) {
        Some(exp) => now >= exp - RENEW_LEAD_SECS,
        None => true,
    }
}

pub enum Renewal {
    Renewed(Tokens),
    /// Cursor answered shouldLogout: the sign-in is dead and only a fresh
    /// Connect flow revives it.
    LoggedOut,
    /// Network or parse failure; retry next cycle.
    Failed,
}

/// POST the refresh-token grant. The reply keeps the old refresh token when
/// the server omits a new one.
pub fn renew(refresh_token: &str) -> Renewal {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .user_agent(crate::claude::USER_AGENT)
        // shouldLogout is a verdict in the body of a non-2xx reply; transport
        // errors must not swallow it or a dead sign-in is never cleared.
        .http_status_as_error(false)
        .build()
        .into();
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "client_id": CLIENT_ID,
        "refresh_token": refresh_token,
    });
    let mut resp = match agent
        .post(TOKEN_URL)
        .header("Content-Type", "application/json")
        .send(body.to_string())
    {
        Ok(r) => r,
        Err(_) => return Renewal::Failed,
    };
    let data = match resp.body_mut().read_to_vec() {
        Ok(d) => d,
        Err(_) => return Renewal::Failed,
    };
    let json: serde_json::Value = match serde_json::from_slice(&data) {
        Ok(j) => j,
        Err(_) => return Renewal::Failed,
    };
    if json.get("shouldLogout").and_then(|v| v.as_bool()) == Some(true) {
        return Renewal::LoggedOut;
    }
    let access = json
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    match access {
        Some(a) => {
            let refresh = json
                .get("refresh_token")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(a)
                .to_string();
            Renewal::Renewed(Tokens {
                access_token: a.to_string(),
                refresh_token: refresh,
            })
        }
        None => Renewal::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_top_level_pools() {
        let reading = parse_bearer(
            br#"{"autoPercentUsed": 22.0, "apiPercentUsed": 41.0, "membershipType": "pro", "billingCycleEnd": "2026-08-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(reading.cursor_models_pct, Some(22.0));
        assert_eq!(reading.other_models_pct, Some(41.0));
        assert_eq!(reading.plan.as_deref(), Some("pro"));
        assert!(reading.period_resets_at.is_some());
    }

    #[test]
    fn reads_plan_usage_nesting_and_string_numbers() {
        let reading = parse_bearer(
            br#"{"planUsage": {"autoPercentUsed": "30.5"}, "membershipType": "pro"}"#,
        )
        .unwrap();
        assert_eq!(reading.cursor_models_pct, Some(30.5));
    }

    #[test]
    fn no_pools_is_none_never_zero() {
        assert!(parse_bearer(br#"{"membershipType": "pro"}"#).is_none());
        assert!(parse_bearer(b"garbage").is_none());
    }

    #[test]
    fn binding_needs_both_pools_and_takes_the_tighter() {
        let both = Reading {
            email: "e".into(),
            plan: "pro".into(),
            cursor_models_pct: Some(60.0),
            other_models_pct: Some(41.0),
            period_resets_at: None,
        };
        assert_eq!(both.binding_pct(), Some(60.0));
        let one = Reading {
            cursor_models_pct: Some(60.0),
            other_models_pct: None,
            ..both.clone()
        };
        assert_eq!(one.binding_pct(), None);
        let out_of_range = Reading {
            cursor_models_pct: Some(140.0),
            other_models_pct: Some(41.0),
            ..both
        };
        assert_eq!(out_of_range.binding_pct(), None, "140% is not a valid pool reading");
    }

    #[test]
    fn cycle_end_three_encodings() {
        // Epoch milliseconds in a string (Connect int64 encoding).
        let ms = cycle_date(&serde_json::json!("1785600000000")).unwrap();
        // Bare number.
        let num = cycle_date(&serde_json::json!(1785600000000.0_f64)).unwrap();
        assert_eq!(ms, num);
        // ISO text.
        assert!(cycle_date(&serde_json::json!("2026-08-01T00:00:00Z")).is_some());
        assert!(cycle_date(&serde_json::json!(null)).is_none());
    }

    #[test]
    fn base64url_roundtrip_lengths() {
        // "hi" is aA — wait, encode by hand: "hi" = 0x68 0x69. base64url of
        // two bytes is three chars: bits 011010 000110 1001xx -> "aGk".
        assert_eq!(base64url_decode("aGk"), Some(b"hi".to_vec()));
        assert_eq!(base64url_decode("aGk="), Some(b"hi".to_vec()));
        // Three bytes encode exactly: "hey" -> "aGV5".
        assert_eq!(base64url_decode("aGV5"), Some(b"hey".to_vec()));
        assert_eq!(base64url_decode("a!k"), None);
    }

    #[test]
    fn jwt_expiry_reads_unix_exp() {
        // Payload {"exp": 1800000000} base64url-encoded by hand construction.
        let payload = base64url_encode_for_test(br#"{"exp": 1800000000}"#);
        let token = format!("header.{payload}.sig");
        let exp = jwt_expiry(&token).unwrap();
        assert!((exp - (1_800_000_000.0 - tower_core::APPLE_EPOCH_OFFSET)).abs() < 0.5);
        assert!(jwt_expiry("not-a-jwt").is_none());
        assert!(jwt_expiry("a.b.c").is_none());
    }

    #[test]
    fn needs_renewal_inside_lead_or_malformed() {
        let now = 1000.0;
        let far = Tokens {
            access_token: make_jwt(now + tower_core::APPLE_EPOCH_OFFSET + 30.0 * 86_400.0),
            refresh_token: String::new(),
        };
        assert!(!needs_renewal(&far, now), "30 days out is outside the 7-day lead");
        let near = Tokens {
            access_token: make_jwt(now + tower_core::APPLE_EPOCH_OFFSET + 3.0 * 86_400.0),
            refresh_token: String::new(),
        };
        assert!(needs_renewal(&near, now), "3 days out is inside the lead");
        let broken = Tokens {
            access_token: "garbage".into(),
            refresh_token: String::new(),
        };
        assert!(needs_renewal(&broken, now), "unreadable exp renews");
    }

    fn base64url_encode_for_test(data: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b0 = chunk[0] as usize;
            out.push(T[b0 >> 2] as char);
            out.push(T[((b0 & 3) << 4) | if chunk.len() > 1 { (chunk[1] as usize) >> 4 } else { 0 }] as char);
            if chunk.len() > 1 {
                let b1 = chunk[1] as usize;
                out.push(T[((b1 & 15) << 2) | if chunk.len() > 2 { (chunk[2] as usize) >> 6 } else { 0 }] as char);
            }
            if chunk.len() > 2 {
                out.push(T[(chunk[2] as usize) & 63] as char);
            }
        }
        out
    }

    fn make_jwt(unix_exp: f64) -> String {
        let payload = format!("{{\"exp\": {}}}", unix_exp as u64);
        format!("h.{}.s", base64url_encode_for_test(payload.as_bytes()))
    }

    #[test]
    fn needs_connect_matches_the_row_error() {
        assert!(needs_connect(Some(CONNECT_REASON)));
        assert!(needs_connect(Some(&refused_own_reason(401))));
        assert!(!needs_connect(Some("network down")));
        assert!(!needs_connect(None));
    }
}
