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
    fn needs_connect_matches_the_row_error() {
        assert!(needs_connect(Some(CONNECT_REASON)));
        assert!(needs_connect(Some(&refused_own_reason(401))));
        assert!(!needs_connect(Some("network down")));
        assert!(!needs_connect(None));
    }
}
