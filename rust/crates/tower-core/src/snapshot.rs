use crate::provider::Provider;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Seconds since the Apple reference date (2001-01-01), matching Swift's `Date`
/// encoding in `accounts.json` and every other persisted Tower file.
pub type AppleTime = f64;

pub const APPLE_EPOCH_OFFSET: f64 = 978_307_200.0;

pub fn unix_to_apple(unix: f64) -> AppleTime {
    unix - APPLE_EPOCH_OFFSET
}

pub fn apple_to_unix(apple: AppleTime) -> f64 {
    apple + APPLE_EPOCH_OFFSET
}

/// An instant as the MCP surface writes it: UTC, milliseconds, `Z`.
pub fn iso_utc(apple: AppleTime) -> String {
    let ms = (apple_to_unix(apple) * 1000.0).round() as i64;
    let (days, ms) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Days since 1970 to a civil date, counting years from March.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// The current time in Apple seconds, for production callers. Tests take `now` as a
/// parameter instead, the same way the Swift code threads `now` through everything.
pub fn apple_now() -> AppleTime {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    unix_to_apple(unix)
}

/// Captured within the TTL: live. Older: stale. Never captured or no reading: unknown.
/// Ordering matches the Swift raw values: live < stale < unknown, so `min`/`max` and
/// sort comparisons pick the same winner as `Trust: Int, Comparable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    Live = 0,
    Stale = 1,
    Unknown = 2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopedLimit {
    pub label: String,
    /// Optional so the writer can reject an out-of-range reading as nil; a missing
    /// percent is "measured but not publishable", distinct from a missing entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "resetsAt")]
    pub resets_at: Option<AppleTime>,
    /// True when percent is 0 because the reset passed, not because a capture said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<bool>,
}

/// The persisted account row. Optional fields stay optional on purpose: rows written
/// before a field existed lack the key, and a missing key must never fail the decode
/// of the whole store.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub email: String,
    pub nickname: String,
    pub plan: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fiveHourPct")]
    pub five_hour_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fiveHourResetsAt")]
    pub five_hour_resets_at: Option<AppleTime>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "weeklyPct")]
    pub weekly_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "weeklyResetsAt")]
    pub weekly_resets_at: Option<AppleTime>,
    /// Reset-derived zero markers, recomputed on every save, never carried over.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fiveHourReset")]
    pub five_hour_reset: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "weeklyReset")]
    pub weekly_reset: Option<bool>,
    #[serde(default)]
    pub scoped: Vec<ScopedLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "capturedAt")]
    pub captured_at: Option<AppleTime>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "lastError")]
    pub last_error: Option<String>,
    /// Highest threshold announced per window, keyed "<window>@<resetEpoch>".
    #[serde(default)]
    pub notified: HashMap<String, f64>,
    /// nil means claude: rows written before providers existed carry no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "creditBalance")]
    pub credit_balance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "balanceUSD")]
    pub balance_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "availablePct")]
    pub available_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "readAt")]
    pub read_at: Option<AppleTime>,
    #[serde(default, deserialize_with = "crate::resets::stored_summary", skip_serializing_if = "Option::is_none", rename = "freeResets")]
    pub free_resets: Option<crate::resets::Summary>,
}

pub const NEEDS_LOGIN_TEXT: &str = "needs login";
/// At or above this percent used, the account has no useful room left.
pub const CAPPED_PCT: f64 = 95.0;
/// A 5h window can move several points in minutes, so readings age out fast.
pub const FRESHNESS_TTL: f64 = 15.0 * 60.0;
/// Legacy resting preference threshold for staleness.
pub const RESTING_STALE_TTL: f64 = 24.0 * 3600.0;

impl AccountSnapshot {
    pub fn kind(&self) -> Provider {
        self.provider.unwrap_or(Provider::Claude)
    }

    /// Store key. Codex is namespaced because one email can hold both a Claude and a
    /// ChatGPT account, and an email-keyed map would let whichever refreshed last win.
    pub fn store_key(email: &str, provider: Provider) -> String {
        if provider == Provider::Claude {
            email.to_string()
        } else {
            format!("{}:{}", provider.as_str(), email)
        }
    }

    pub fn id(&self) -> String {
        Self::store_key(&self.email, self.kind())
    }

    /// A Claude row needs login whenever Tower holds no readable token for it.
    pub fn needs_login(&self) -> bool {
        self.kind() == Provider::Claude
            && self
                .last_error
                .as_deref()
                .map(|e| e.starts_with(NEEDS_LOGIN_TEXT))
                .unwrap_or(false)
    }

    /// A refused retained item needs the user's Re-trust action, not a timer.
    pub fn needs_retrust(&self) -> bool {
        self.needs_login() && self.last_error.as_deref().is_some_and(|s| s.contains("unreadable ("))
    }

    /// Reset arithmetic for the captured window: after the reset instant the number is
    /// an estimate of 0, and only a fresh capture can establish current room.
    pub fn effective(
        pct: Option<f64>,
        resets_at: Option<AppleTime>,
        now: AppleTime,
    ) -> (Option<f64>, bool) {
        let Some(pct) = pct else { return (None, false) };
        if let Some(r) = resets_at {
            if now >= r {
                return (Some(0.0), true);
            }
        }
        (Some(pct), false)
    }

    pub fn effective_five_hour(&self, now: AppleTime) -> (Option<f64>, bool) {
        Self::effective(self.five_hour_pct, self.five_hour_resets_at, now)
    }

    pub fn effective_weekly(&self, now: AppleTime) -> (Option<f64>, bool) {
        Self::effective(self.weekly_pct, self.weekly_resets_at, now)
    }

    /// Only a successful capture renews trust. The 15 minute capture TTL is stricter
    /// than every provider's shortest quota window, including Claude's five hours.
    pub fn trust(
        pct: Option<f64>,
        _resets_at: Option<AppleTime>,
        captured_at: Option<AppleTime>,
        now: AppleTime,
    ) -> Trust {
        if pct.is_none() {
            return Trust::Unknown;
        }
        let Some(captured_at) = captured_at else {
            return Trust::Unknown;
        };
        let age = now - captured_at;
        if (0.0..=FRESHNESS_TTL).contains(&age) {
            Trust::Live
        } else {
            Trust::Stale
        }
    }

    pub fn trust_five_hour(&self, now: AppleTime) -> Trust {
        Self::trust(self.five_hour_pct, self.five_hour_resets_at, self.captured_at, now)
    }

    pub fn trust_weekly(&self, now: AppleTime) -> Trust {
        Self::trust(self.weekly_pct, self.weekly_resets_at, self.captured_at, now)
    }

    /// Worst trust across the windows THIS PROVIDER ACTUALLY HAS. A window that cannot
    /// exist (Codex has no 5h) must not make the account look untrustworthy.
    pub fn worst_trust(&self, now: AppleTime) -> Trust {
        if self.needs_login() {
            return if self.captured_at.is_none() {
                Trust::Unknown
            } else {
                Trust::Stale
            };
        }
        if !self.kind().has_five_hour_window() {
            return self.trust_weekly(now);
        }
        self.trust_five_hour(now).max(self.trust_weekly(now))
    }

    /// A fresh Claude capture whose reply carried the weekly window and no 5h one.
    pub fn five_hour_unreported(&self, now: AppleTime) -> bool {
        self.kind() == Provider::Claude
            && !self.needs_login()
            && self.five_hour_pct.is_none()
            && self.weekly_pct.is_some()
            && self.trust_weekly(now) == Trust::Live
    }

    /// Percent USED, not headroom: 90 means nearly full. Stale readings included;
    /// callers must check trust separately. Never render nil as "0% used".
    pub fn used_pct(&self, now: AppleTime) -> Option<f64> {
        let a = self.effective_five_hour(now).0;
        let b = self.effective_weekly(now).0;
        match (a, b) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (Some(x), None) => Some(x),
            (None, Some(y)) => Some(y),
            (None, None) => None,
        }
    }

    /// Displayed room, derived from the binding constraint, never negative.
    pub fn room_pct(&self, now: AppleTime) -> Option<f64> {
        self.used_pct(now).map(|u| (100.0 - u).max(0.0))
    }

    pub fn is_over_cap(&self, now: AppleTime) -> bool {
        self.used_pct(now).unwrap_or(0.0) > 100.0
    }

    /// Binding constraint counted ONLY from windows we can still vouch for.
    pub fn trusted_used_pct(&self, now: AppleTime) -> Option<f64> {
        if self.needs_login() {
            return None;
        }
        let a = if self.trust_five_hour(now) == Trust::Live {
            self.effective_five_hour(now).0
        } else {
            None
        };
        let b = if self.trust_weekly(now) == Trust::Live {
            self.effective_weekly(now).0
        } else {
            None
        };
        match (a, b) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (Some(x), None) => Some(x),
            (None, Some(y)) => Some(y),
            (None, None) => None,
        }
    }

    /// The window that binds right now, counting only windows with a live capture.
    /// Returns (window label, pct, resets_at).
    pub fn live_binding_window(&self, now: AppleTime) -> Option<(String, f64, Option<AppleTime>)> {
        if self.needs_login() {
            return None;
        }
        let mut best: Option<(String, f64, Option<AppleTime>)> = None;
        if self.kind().has_five_hour_window()
            && self.trust_five_hour(now) == Trust::Live
        {
            if let Some(p) = self.effective_five_hour(now).0 {
                best = Some(("5h".to_string(), p, self.five_hour_resets_at));
            }
        }
        if self.trust_weekly(now) == Trust::Live {
            if let Some(p) = self.effective_weekly(now).0 {
                if p > best.as_ref().map(|b| b.1).unwrap_or(-1.0) {
                    best = Some((
                        self.kind().primary_window_label().to_string(),
                        p,
                        self.weekly_resets_at,
                    ));
                }
            }
        }
        best
    }

    /// Whether this account may be recommended as having room. Requires EVERY ranked
    /// window to be live: the window we cannot see could be the binding constraint.
    pub fn is_recommendable(&self, now: AppleTime) -> bool {
        self.worst_trust(now) == Trust::Live && self.trusted_used_pct(now).is_some()
    }

    /// Live accounts first, then by worst binding constraint. A stale reading must
    /// never outrank a live one, and a never-captured account sorts last.
    pub fn ranked(a: &AccountSnapshot, b: &AccountSnapshot, now: AppleTime) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let ta = a.worst_trust(now);
        let tb = b.worst_trust(now);
        if ta != tb {
            return ta.cmp(&tb);
        }
        if ta != Trust::Live {
            // Unknown room has no meaningful numeric order: keep the roster stable by name.
            return if a.nickname == b.nickname {
                a.id().cmp(&b.id())
            } else {
                a.nickname.cmp(&b.nickname)
            };
        }
        let ha = a.used_pct(now).unwrap_or(9_999.0);
        let hb = b.used_pct(now).unwrap_or(9_999.0);
        if ha != hb {
            return ha.partial_cmp(&hb).unwrap_or(Ordering::Equal);
        }
        a.nickname.cmp(&b.nickname)
    }

    /// Weekly-scoped model limits that are live AND exhausted, by label.
    /// INFORMATIONAL ONLY: they must not gate recommendability.
    pub fn exhausted_scoped(&self, now: AppleTime) -> Vec<String> {
        self.scoped
            .iter()
            .filter(|s| {
                Self::trust(s.percent, s.resets_at, self.captured_at, now) == Trust::Live
                    && Self::effective(s.percent, s.resets_at, now).0.unwrap_or(0.0) >= 100.0
            })
            .map(|s| s.label.clone())
            .collect()
    }

    pub fn fable_scope(&self) -> Option<&ScopedLimit> {
        self.scoped.iter().find(|s| s.label.eq_ignore_ascii_case("fable"))
    }

    /// The cause a resting or unrated row leads with, or None when there is no named
    /// reason beyond age.
    pub fn resting_cause(&self) -> Option<&'static str> {
        if self.needs_retrust() {
            return Some("needs your click");
        }
        if self.needs_login() {
            return Some(NEEDS_LOGIN_TEXT);
        }
        let error = self.last_error.as_deref().unwrap_or("");
        if error.is_empty() {
            return None;
        }
        // Codex reports a spent plan as a successful read with the cap message beside a
        // measured 100%. That is a cap, not a failed read.
        if self.kind() == Provider::Codex && self.weekly_pct.unwrap_or(0.0) >= 100.0 {
            return None;
        }
        if error.contains("refused") {
            return Some("session refused");
        }
        if self.kind() == Provider::Cursor && cursor_needs_connect(error) {
            return Some("not connected");
        }
        Some("read failed")
    }

    /// The fix a resting Cursor row names.
    pub fn cursor_resting_remedy(&self) -> &'static str {
        let needs = self
            .last_error
            .as_deref()
            .map(cursor_needs_connect)
            .unwrap_or(false);
        if needs || self.resting_cause() == Some("session refused") {
            "connect Cursor"
        } else {
            "retry on refresh"
        }
    }

    /// The poll attempt that explains a stored cause: read_at postdating the last good
    /// capture means the failure is younger than the numbers.
    pub fn failed_poll_at(&self) -> Option<AppleTime> {
        self.resting_cause()?;
        let read_at = self.read_at?;
        if read_at > self.captured_at.unwrap_or(f64::NEG_INFINITY) {
            Some(read_at)
        } else {
            None
        }
    }
}

/// CursorUsage.needsConnect: the stored error words for a refused or missing sign-in.
/// Ported conservatively; exact wire text lives in Providers.swift's Cursor probe.
pub fn cursor_needs_connect(error: &str) -> bool {
    let e = error.to_lowercase();
    e.contains("not connected") || e.contains("sign in") || e.contains("needs connect")
}

// MARK: - Resting

/// Why a row is not worth reading right now. Capped and stale are different failures:
/// no room versus no knowledge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RestReason {
    NeedsRetrust,
    Capped(f64),
    /// Cursor's metered pool full while unmetered Auto still runs.
    MeteredCapped(f64),
    Stale(f64),
    CappedAndStale(f64, f64),
    NeverCaptured,
}

impl RestReason {
    pub fn is_capped(&self) -> bool {
        matches!(
            self,
            RestReason::Capped(_) | RestReason::MeteredCapped(_) | RestReason::CappedAndStale(_, _)
        )
    }

    pub fn is_stale(&self) -> bool {
        matches!(
            self,
            RestReason::Stale(_) | RestReason::CappedAndStale(_, _) | RestReason::NeverCaptured
        )
    }

    /// Whether a CLOCK decides when this row comes back. A capped row is a passive
    /// wait; a stale row is an ACTION: switch into it and refresh resolves it now.
    pub fn is_time_gated(&self) -> bool {
        matches!(
            self,
            RestReason::Capped(_) | RestReason::MeteredCapped(_) | RestReason::CappedAndStale(_, _)
        )
    }

    pub fn text(&self) -> String {
        match self {
            RestReason::NeedsRetrust => "needs your click".into(),
            RestReason::Capped(p) => format!("capped {}%", p.round() as i64),
            RestReason::MeteredCapped(p) => {
                format!("Opus pool capped {}% · Auto unmetered", p.round() as i64)
            }
            RestReason::Stale(t) => format!("stale {}", age_str(*t)),
            RestReason::CappedAndStale(p, t) => {
                format!("capped {}% · stale {}", p.round() as i64, age_str(*t))
            }
            RestReason::NeverCaptured => "never captured".to_string(),
        }
    }
}

/// Which failures count as resting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestRule {
    Capped,
    Stale,
    Either,
}

impl AccountSnapshot {
    pub fn resting_reason(&self, rule: RestRule, now: AppleTime) -> Option<RestReason> {
        if self.needs_retrust() {
            return Some(RestReason::NeedsRetrust);
        }
        if self.needs_login() {
            return match self.captured_at {
                Some(c) => Some(RestReason::Stale((now - c).max(0.0))),
                None => Some(RestReason::NeverCaptured),
            };
        }
        // Money never rests: a balance is not a quota waiting to reopen.
        if !self.kind().is_rankable() {
            return None;
        }
        let Some(captured_at) = self.captured_at else {
            return if rule == RestRule::Capped {
                None
            } else {
                Some(RestReason::NeverCaptured)
            };
        };
        let age = now - captured_at;
        let is_stale = age > RESTING_STALE_TTL;

        // Aggregates only: a scoped limit no longer counts as capped.
        let worst = self.used_pct(now);
        let is_capped = worst.unwrap_or(0.0) >= CAPPED_PCT;

        match rule {
            RestRule::Capped if !is_capped => return None,
            RestRule::Stale if !is_stale => return None,
            RestRule::Either if !(is_capped || is_stale) => return None,
            _ => {}
        }

        if is_capped && is_stale {
            if let Some(w) = worst {
                return Some(RestReason::CappedAndStale(w, age));
            }
        }
        // Cursor: a full metered pool refuses Opus but not Auto, so it gets its own words.
        if is_capped
            && self.kind() == Provider::Cursor
            && CursorPool::auto_open(self, now)
        {
            if let Some(metered) = CursorPool::pool_pct(self, CursorPool::METERED_LABEL, now) {
                if metered >= CAPPED_PCT {
                    return Some(RestReason::MeteredCapped(metered));
                }
            }
        }
        if is_capped {
            if let Some(w) = worst {
                return Some(RestReason::Capped(w));
            }
        }
        Some(RestReason::Stale(age))
    }
}

// MARK: - Cursor pools

pub struct CursorPool;

impl CursorPool {
    pub const AUTO_LABEL: &'static str = "Cursor Models";
    pub const METERED_LABEL: &'static str = "Other Models";

    pub fn display_label(stored: &str) -> &str {
        match stored {
            Self::AUTO_LABEL => "Auto unmetered",
            Self::METERED_LABEL => "Opus metered",
            other => other,
        }
    }

    /// A pool's stored, reset-aware reading, live or not.
    pub fn pool_pct(snap: &AccountSnapshot, label: &str, now: AppleTime) -> Option<f64> {
        if snap.kind() != Provider::Cursor {
            return None;
        }
        let pool = snap.scoped.iter().find(|s| s.label == label)?;
        AccountSnapshot::effective(pool.percent, pool.resets_at, now).0
    }

    /// Whether the Auto pool is below the cap. Unknown counts as open: the operator's
    /// word is that Auto is unmetered, and only a measured full pool overrides it.
    pub fn auto_open(snap: &AccountSnapshot, now: AppleTime) -> bool {
        Self::pool_pct(snap, Self::AUTO_LABEL, now).unwrap_or(0.0) < CAPPED_PCT
    }

    /// The metered pool's live, reset-aware reading, nil when not live.
    pub fn metered_pct(snap: &AccountSnapshot, now: AppleTime) -> Option<f64> {
        if snap.kind() != Provider::Cursor {
            return None;
        }
        let pool = snap.scoped.iter().find(|s| s.label == Self::METERED_LABEL)?;
        if AccountSnapshot::trust(pool.percent, pool.resets_at, snap.captured_at, now) != Trust::Live {
            return None;
        }
        AccountSnapshot::effective(pool.percent, pool.resets_at, now).0
    }

    /// Whether Opus (and every other metered model) is being refused on this seat.
    pub fn opus_refused(snap: &AccountSnapshot, now: AppleTime) -> bool {
        Self::metered_pct(snap, now).unwrap_or(0.0) >= CAPPED_PCT
    }
}

// MARK: - Formatting shared with the CLI

/// `CLI.age`: "just now" under 90 seconds, then minutes, hours, days.
pub fn age_str(seconds: f64) -> String {
    let s = seconds as i64;
    if s < 90 {
        "just now".to_string()
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86_400 {
        format!("{}h ago", s / 3600)
    } else {
        format!("{}d ago", s / 86_400)
    }
}

pub fn age_of(d: Option<AppleTime>, now: AppleTime) -> String {
    match d {
        None => "never".to_string(),
        Some(d) => age_str(now - d),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instants_print_as_utc_with_milliseconds() {
        assert_eq!(iso_utc(0.0), "2001-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(unix_to_apple(1_709_210_096.5)), "2024-02-29T12:34:56.500Z");
        assert_eq!(iso_utc(unix_to_apple(1_798_761_599.0)), "2026-12-31T23:59:59.000Z");
    }

    fn row(email: &str) -> AccountSnapshot {
        AccountSnapshot {
            email: email.to_string(),
            nickname: email
                .split('@')
                .next()
                .unwrap_or(email)
                .chars()
                .take(6)
                .collect(),
            plan: "max".to_string(),
            tier: None,
            five_hour_pct: None,
            five_hour_resets_at: None,
            weekly_pct: None,
            weekly_resets_at: None,
            five_hour_reset: None,
            weekly_reset: None,
            scoped: vec![],
            captured_at: None,
            last_error: None,
            notified: HashMap::new(),
            provider: None,
            credit_balance: None,
            balance_usd: None,
            available_pct: None,
            crossing: None,
            model: None,
            source: None,
            read_at: None,
            free_resets: None,
        }
    }

    const NOW: AppleTime = 1000.0;

    #[test]
    fn trust_requires_capture_within_ttl() {
        assert_eq!(
            AccountSnapshot::trust(Some(10.0), None, Some(NOW - 60.0), NOW),
            Trust::Live
        );
        assert_eq!(
            AccountSnapshot::trust(Some(10.0), None, Some(NOW - FRESHNESS_TTL - 1.0), NOW),
            Trust::Stale
        );
        assert_eq!(AccountSnapshot::trust(None, None, Some(NOW), NOW), Trust::Unknown);
        assert_eq!(AccountSnapshot::trust(Some(10.0), None, None, NOW), Trust::Unknown);
    }

    #[test]
    fn reset_window_reads_zero_and_marked() {
        let (pct, reset) = AccountSnapshot::effective(Some(50.0), Some(NOW - 1.0), NOW);
        assert_eq!(pct, Some(0.0));
        assert!(reset);
        let (pct, reset) = AccountSnapshot::effective(Some(50.0), Some(NOW + 100.0), NOW);
        assert_eq!(pct, Some(50.0));
        assert!(!reset);
    }

    #[test]
    fn codex_does_not_need_five_hour_to_be_live() {
        let mut r = row("codex@example.com");
        r.provider = Some(Provider::Codex);
        r.weekly_pct = Some(35.0);
        r.captured_at = Some(NOW - 60.0);
        assert_eq!(r.worst_trust(NOW), Trust::Live);
        assert!(r.is_recommendable(NOW));
    }

    #[test]
    fn claude_with_missing_five_hour_is_unknown() {
        let mut r = row("c@example.com");
        r.weekly_pct = Some(35.0);
        r.captured_at = Some(NOW - 60.0);
        // 5h missing: worst trust is unknown, cannot recommend, but five_hour_unreported
        assert_eq!(r.worst_trust(NOW), Trust::Unknown);
        assert!(!r.is_recommendable(NOW));
        assert!(r.five_hour_unreported(NOW));
    }

    #[test]
    fn ranked_live_beats_stale_and_lower_used_beats_higher() {
        let mut live_low = row("low@example.com");
        live_low.five_hour_pct = Some(10.0);
        live_low.weekly_pct = Some(10.0);
        live_low.captured_at = Some(NOW - 60.0);
        let mut live_high = row("high@example.com");
        live_high.five_hour_pct = Some(90.0);
        live_high.weekly_pct = Some(90.0);
        live_high.captured_at = Some(NOW - 60.0);
        let mut stale = row("stale@example.com");
        stale.five_hour_pct = Some(1.0);
        stale.weekly_pct = Some(1.0);
        stale.captured_at = Some(NOW - 7200.0);

        assert_eq!(
            AccountSnapshot::ranked(&live_low, &live_high, NOW),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            AccountSnapshot::ranked(&live_high, &stale, NOW),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            AccountSnapshot::ranked(&stale, &live_low, NOW),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn used_pct_never_confuses_missing_with_zero() {
        let r = row("x@example.com");
        assert_eq!(r.used_pct(NOW), None);
        assert_eq!(r.room_pct(NOW), None);
    }

    #[test]
    fn store_key_namespaces_non_claude() {
        assert_eq!(
            AccountSnapshot::store_key("a@b.c", Provider::Claude),
            "a@b.c"
        );
        assert_eq!(
            AccountSnapshot::store_key("a@b.c", Provider::Codex),
            "codex:a@b.c"
        );
    }

    #[test]
    fn resting_never_captured_and_stale() {
        let mut r = row("n@example.com");
        r.weekly_pct = Some(10.0);
        assert_eq!(
            r.resting_reason(RestRule::Either, NOW),
            Some(RestReason::NeverCaptured)
        );
        r.captured_at = Some(NOW - 25.0 * 3600.0);
        match r.resting_reason(RestRule::Either, NOW) {
            Some(RestReason::Stale(_)) | Some(RestReason::CappedAndStale(_, _)) => {}
            other => panic!("expected stale, got {other:?}"),
        }
    }

    #[test]
    fn money_never_rests() {
        let mut r = row("o@local");
        r.provider = Some(Provider::Openrouter);
        r.balance_usd = Some(0.0);
        assert_eq!(r.resting_reason(RestRule::Either, NOW), None);
    }

    #[test]
    fn cursor_metered_cap_gets_own_reason() {
        let mut r = row("c@example.com");
        r.provider = Some(Provider::Cursor);
        r.weekly_pct = Some(97.0);
        r.weekly_resets_at = Some(NOW + 1000.0);
        r.captured_at = Some(NOW - 60.0);
        r.scoped = vec![
            ScopedLimit {
                label: CursorPool::AUTO_LABEL.to_string(),
                percent: Some(20.0),
                resets_at: Some(NOW + 1000.0),
                reset: None,
            },
            ScopedLimit {
                label: CursorPool::METERED_LABEL.to_string(),
                percent: Some(99.0),
                resets_at: Some(NOW + 1000.0),
                reset: None,
            },
        ];
        assert_eq!(
            r.resting_reason(RestRule::Either, NOW),
            Some(RestReason::MeteredCapped(99.0))
        );
        assert!(CursorPool::opus_refused(&r, NOW));
        assert!(CursorPool::auto_open(&r, NOW));
    }

    #[test]
    fn age_formatting() {
        assert_eq!(age_str(30.0), "just now");
        assert_eq!(age_str(300.0), "5m ago");
        assert_eq!(age_str(7200.0), "2h ago");
        assert_eq!(age_str(200_000.0), "2d ago");
        assert_eq!(age_of(None, NOW), "never");
    }
}
