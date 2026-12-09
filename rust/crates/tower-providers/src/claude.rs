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
pub fn parse_iso_date(s: &str) -> Option<AppleTime> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // Split into "YYYY-MM-DDTHH:MM:SS", optional ".ffffff", and zone "Z|+HH:MM".
    let bytes = s.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    let mut unix = days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec;

    let rest = &s[19..];
    let mut idx = 0;
    let rb = rest.as_bytes();
    if rb.first() == Some(&b'.') {
        idx += 1;
        let start = idx;
        while idx < rb.len() && rb[idx].is_ascii_digit() {
            idx += 1;
        }
        // Fractional seconds: the value is sub-second precision; converting to
        // integer nanoseconds is unnecessary noise at the resolution Tower
        // cares about, so the fraction only has to parse, not count.
        if idx == start {
            return None;
        }
    }
    match rb.get(idx) {
        Some(b'Z') | None => {}
        Some(b'+') | Some(b'-') => {
            let sign: i64 = if rb[idx] == b'+' { 1 } else { -1 };
            let zone = &rest[idx + 1..];
            let zdigits: String = zone.chars().filter(|c| c.is_ascii_digit()).collect();
            if zdigits.len() < 4 {
                return None;
            }
            let tzh: i64 = zdigits[0..2].parse().ok()?;
            let tzm: i64 = zdigits[2..4].parse().ok()?;
            unix -= sign * (tzh * 3600 + tzm * 60);
        }
        _ => return None,
    }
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

    #[test]
    fn parses_six_fractional_digits() {
        let t = parse_iso_date("2026-07-24T23:10:00.499475+00:00");
        assert!(t.is_some());
        let z = parse_iso_date("2026-07-24T23:10:00Z");
        assert_eq!(z, t.map(|v| v)); // same instant, fraction irrelevant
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
}
