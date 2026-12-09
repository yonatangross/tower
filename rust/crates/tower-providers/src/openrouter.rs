//! The OpenRouter budget probe.
//!
//! OpenRouter spend against a self-declared monthly budget.
//!
//! ⚠️ UNVERIFIED WIRE SHAPE (carried over from the Swift implementation note):
//! the response decoding has never been exercised against a live response.
//! Every failure path therefore returns None rather than a zero, and the UI
//! hides the section entirely when it gets None. Tower must never draw a $0.00
//! budget that is really "we could not ask".

use serde::Deserialize;

pub const ENDPOINT: &str = "https://openrouter.ai/api/v1/credits";

/// Stable local identity for the one balance-backed provider row. This is not
/// an account email; it is a schema key that lets the shared quota cache carry
/// money alongside the account-based providers without colliding with one.
pub const STORE_EMAIL: &str = "openrouter@local";

/// OPTIONAL self-imposed cap, overriding the account's own credit ceiling.
/// Unset is the normal case: the API reports the real ceiling and guessing one
/// is worse than reading it.
pub const BUDGET_KEY: &str = "openrouter.monthlyBudgetUSD";

#[derive(Debug, Deserialize)]
pub struct CreditsResponse {
    pub data: Option<CreditsData>,
}

#[derive(Debug, Deserialize)]
pub struct CreditsData {
    pub total_credits: Option<f64>,
    pub total_usage: Option<f64>,
}

/// A pay-as-you-go BALANCE. OpenRouter's own dashboard leads with exactly one
/// number, "TOTAL AVAILABLE $15.20", and so should this.
///
/// `limit` is NOT a budget: it is cumulative lifetime top-ups, so "62% used"
/// measures nothing an operator can act on. The actionable quantity is what is
/// LEFT, and the alarm has to fire when that runs low, not when spend runs high.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub spent: f64,
    pub limit: f64,
}

impl Budget {
    /// The headline. Matches the dashboard's TOTAL AVAILABLE.
    pub fn available(&self) -> f64 {
        (self.limit - self.spent).max(0.0)
    }

    /// Fraction of top-ups still unspent. Low is bad, the inverse of a quota.
    pub fn available_pct(&self) -> f64 {
        if self.limit > 0.0 {
            (self.available() / self.limit * 100.0).max(0.0)
        } else {
            0.0
        }
    }

    pub fn pct(&self) -> f64 {
        if self.limit > 0.0 {
            (self.spent / self.limit * 100.0).min(100.0)
        } else {
            0.0
        }
    }
}

/// The row error a refused key leaves in the store. One spelling, shared by the
/// writer and `persisted_outcome`, so the panel can tell a refusal from a
/// network miss on reload.
pub fn refused_error(code: u16) -> String {
    format!("OpenRouter key refused (HTTP {code}).")
}

pub const UNREADABLE_ERROR: &str =
    "could not read OpenRouter balance (network, or the response did not parse)";

pub fn refused_code(error: &str) -> Option<u16> {
    let head = "OpenRouter key refused (HTTP ";
    let tail = ").";
    if !error.starts_with(head) || !error.ends_with(tail) {
        return None;
    }
    error[head.len()..error.len() - tail.len()].parse().ok()
}

pub fn parse_credits(data: &[u8]) -> Result<CreditsResponse, serde_json::Error> {
    serde_json::from_slice(data)
}

/// A credits reply into a budget, or None when the reply carries neither side
/// of the subtraction. `total_credits` is the lifetime top-up total and
/// `total_usage` the lifetime spend.
pub fn budget(reply: &CreditsResponse) -> Option<Budget> {
    let data = reply.data.as_ref()?;
    Some(Budget {
        spent: data.total_usage?,
        limit: data.total_credits?,
    })
}

/// The store keeps what is left and its share of top-ups, so the top-up total
/// is recoverable exactly. A zero share means nothing is left (or nothing was
/// added).
pub fn budget_from_row(available: f64, available_pct: Option<f64>) -> Budget {
    let pct = available_pct.unwrap_or(0.0);
    let limit = if pct > 0.0 { available * 100.0 / pct } else { available };
    Budget {
        spent: (limit - available).max(0.0),
        limit,
    }
}

pub fn fetch(key: &str) -> Result<Budget, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .user_agent(crate::claude::USER_AGENT)
        .build()
        .into();
    let mut resp = agent
        .get(ENDPOINT)
        .header("Authorization", &format!("Bearer {key}"))
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => refused_error(code),
            other => format!("{UNREADABLE_ERROR}: {other}"),
        })?;
    if !(200..300).contains(&resp.status().as_u16()) {
        return Err(refused_error(resp.status().as_u16()));
    }
    let body = resp
        .body_mut()
        .read_to_vec()
        .map_err(|e| format!("{UNREADABLE_ERROR}: {e}"))?;
    let parsed = parse_credits(&body).map_err(|e| format!("{UNREADABLE_ERROR}: {e}"))?;
    budget(&parsed).ok_or_else(|| UNREADABLE_ERROR.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_is_the_headline() {
        let b = Budget { spent: 4.80, limit: 20.0 };
        assert_eq!(b.available(), 15.20);
        assert_eq!(b.available_pct(), 76.0);
        assert_eq!(b.pct(), 24.0);
    }

    #[test]
    fn zero_limit_never_divides() {
        let b = Budget { spent: 0.0, limit: 0.0 };
        assert_eq!(b.available_pct(), 0.0);
        assert_eq!(b.pct(), 0.0);
    }

    #[test]
    fn overspend_clamps_at_zero() {
        let b = Budget { spent: 25.0, limit: 20.0 };
        assert_eq!(b.available(), 0.0);
    }

    #[test]
    fn parses_wire_shape() {
        let reply = parse_credits(
            br#"{"data": {"total_credits": 20.0, "total_usage": 4.8}}"#,
        )
        .unwrap();
        let b = budget(&reply).unwrap();
        assert_eq!(b.limit, 20.0);
        assert_eq!(b.spent, 4.8);
    }

    #[test]
    fn missing_fields_are_no_budget_not_zero() {
        let reply = parse_credits(br#"{"data": {"total_credits": 20.0}}"#).unwrap();
        assert!(budget(&reply).is_none());
        let empty = parse_credits(br#"{"data": null}"#).unwrap();
        assert!(budget(&empty).is_none());
    }

    #[test]
    fn refused_error_roundtrips() {
        let err = refused_error(401);
        assert_eq!(err, "OpenRouter key refused (HTTP 401).");
        assert_eq!(refused_code(&err), Some(401));
        assert_eq!(refused_code("some other error"), None);
        assert_eq!(refused_code(UNREADABLE_ERROR), None);
    }

    #[test]
    fn row_recovers_topups_exactly() {
        let original = Budget { spent: 4.80, limit: 20.0 };
        let recovered = budget_from_row(original.available(), Some(original.available_pct()));
        assert!((recovered.limit - 20.0).abs() < 1e-9);
        assert!((recovered.spent - 4.80).abs() < 1e-9);
        // Zero share means nothing left, or nothing added: limit collapses to available.
        let zero = budget_from_row(0.0, Some(0.0));
        assert_eq!(zero.limit, 0.0);
    }
}
