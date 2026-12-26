//! Pace: how long a seat lasts at the floor's measured burn. Ported from
//! Pace.swift. Percent used says nothing about size: a 20x seat holds four
//! times the work of a 5x one, so the same floor fills the 5x seat four times
//! faster. The burn is measured on the active seat (the only one the floor is
//! drawing on), in that seat's own percent per hour, and scaled to each
//! candidate by the ratio of their sizes.

use crate::provider::Provider;
use crate::snapshot::{AccountSnapshot, AppleTime};

/// One capture of a seat's two windows, kept beside accounts.json so Tower can
/// tell how fast the floor burns a seat.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct PaceSample {
    pub at: AppleTime,
    #[serde(rename = "fiveHour", skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly: Option<f64>,
    #[serde(rename = "fiveHourResetsAt", skip_serializing_if = "Option::is_none")]
    pub five_hour_resets_at: Option<AppleTime>,
    #[serde(rename = "weeklyResetsAt", skip_serializing_if = "Option::is_none")]
    pub weekly_resets_at: Option<AppleTime>,
}

/// The newest capture is compared with the oldest one inside this span.
pub const SPAN: f64 = 90.0 * 60.0;
/// Two captures closer than this are noise, not a pace.
pub const MINIMUM_GAP: f64 = 5.0 * 60.0;
/// Samples older than this are dropped from the log.
pub const KEEP: f64 = 6.0 * 3600.0;
pub const MAX_SAMPLES: usize = 48;

/// The floor's burn on the active seat, in that seat's percent per hour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Burn {
    pub five_hour_per_hour: Option<f64>,
    pub weekly_per_hour: Option<f64>,
    /// The active seat's size (20 for max 20x, 5 for max 5x), None when unknown.
    pub size: Option<f64>,
}

/// The seat's size from its rate limit tier: 20 for max 20x, 5 for max 5x.
pub fn size_of(a: &AccountSnapshot) -> Option<f64> {
    let tier = a.tier.as_deref()?.to_lowercase();
    if tier.contains("20x") {
        Some(20.0)
    } else if tier.contains("5x") {
        Some(5.0)
    } else {
        None
    }
}

/// The burn from one seat's samples: newest against the oldest inside SPAN, at
/// least MINIMUM_GAP apart. A window whose reset moved between the two captures
/// has no burn (it refilled), and neither does a window that went down.
pub fn burn(samples: &[PaceSample], size: Option<f64>, now: AppleTime) -> Option<Burn> {
    let mut sorted: Vec<&PaceSample> = samples.iter().filter(|s| s.at <= now).collect();
    sorted.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    let newest = sorted.last()?;
    let oldest = sorted.iter().find(|s| {
        let gap = newest.at - s.at;
        (MINIMUM_GAP..=SPAN).contains(&gap)
    })?;
    let hours = (newest.at - oldest.at) / 3600.0;
    fn rate(a: Option<f64>, b: Option<f64>, ra: Option<AppleTime>, rb: Option<AppleTime>, hours: f64) -> Option<f64> {
        let (a, b) = (a?, b?);
        if b < a {
            return None;
        }
        if let (Some(ra), Some(rb)) = (ra, rb) {
            if (ra - rb).abs() > 60.0 {
                return None;
            }
        }
        Some((b - a) / hours)
    }
    let five = rate(oldest.five_hour, newest.five_hour, oldest.five_hour_resets_at, newest.five_hour_resets_at, hours);
    let week = rate(oldest.weekly, newest.weekly, oldest.weekly_resets_at, newest.weekly_resets_at, hours);
    if five.is_none() && week.is_none() {
        return None;
    }
    Some(Burn { five_hour_per_hour: five, weekly_per_hour: week, size })
}

/// Seconds until the seat runs out at `burn`, scaled to its size. A window that
/// would refill before it empties does not bind: f64::INFINITY. None when
/// there is no live reading, zero burn (pace unknown), or no rate. The
/// double-option of Swift collapses to: outer None = no pace at all; infinity
/// = outlasts resets.
pub fn lasts_for(a: &AccountSnapshot, burn: &Burn, now: AppleTime) -> Option<f64> {
    if a.kind() != Provider::Claude || !(a.is_recommendable(now) || a.five_hour_unreported(now)) {
        return None;
    }
    // Unknown size on either side: assume the same size rather than guess a ratio.
    let ratio = match (burn.size, size_of(a)) {
        (Some(from), Some(to)) if to > 0.0 => from / to,
        _ => 1.0,
    };
    // None = input missing; Some(None) = present but unbounded; Some(Some(s)) = seconds.
    fn window(used: Option<f64>, per_hour: Option<f64>, resets_at: Option<AppleTime>, ratio: f64, now: AppleTime) -> Option<Option<f64>> {
        let (used, per_hour) = (used?, per_hour?);
        let scaled = per_hour * ratio;
        if scaled <= 0.0 {
            // Zero burn means no work measured in the span, not "lasts forever".
            return Some(None);
        }
        let empty = (100.0 - used).max(0.0) / scaled * 3600.0;
        if let Some(resets) = resets_at {
            if resets - now <= empty {
                return Some(Some(f64::INFINITY));
            }
        }
        Some(Some(empty))
    }
    let five = if a.kind().has_five_hour_window() {
        window(a.effective_five_hour(now).0, burn.five_hour_per_hour, a.five_hour_resets_at, ratio, now)
    } else {
        Some(None)
    };
    let week = window(a.effective_weekly(now).0, burn.weekly_per_hour, a.weekly_resets_at, ratio, now);
    let mut known: Vec<f64> = Vec::new();
    for w in [five, week] {
        if let Some(Some(s)) = w {
            known.push(s);
        }
    }
    known.iter().copied().reduce(f64::min)
}

/// The plain words for `lasts_for`.
pub fn text(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds else { return "pace unknown".to_string() };
    if seconds == f64::INFINITY {
        return "lasts past its resets at this pace".to_string();
    }
    let s = seconds.max(60.0) as u64;
    if s < 3600 {
        return format!("lasts about {}m at this pace", s / 60);
    }
    let m = (s % 3600) / 60;
    if m >= 5 {
        format!("lasts about {}h{}m at this pace", s / 3600, m)
    } else {
        format!("lasts about {}h at this pace", s / 3600)
    }
}

/// The floor's burn now: the verified active Claude seat's samples, scaled to
/// its size.
pub fn floor_burn(
    active_email: Option<&str>,
    accounts: &std::collections::HashMap<String, AccountSnapshot>,
    samples: &std::collections::HashMap<String, Vec<PaceSample>>,
    now: AppleTime,
) -> Option<Burn> {
    let active_email = active_email?;
    let active = accounts
        .values()
        .find(|a| a.email == active_email && a.kind() == Provider::Claude)?;
    let own = samples.get(&active.id())?;
    burn(own, size_of(active), now)
}

/// Re-orders the live Claude rows of an already ranked list by how long each
/// lasts, longest first, in the slots they already hold. Every other row stays
/// where it is, so the order stays a valid ranking for the mixed provider list.
pub fn reorder(ranked: &[AccountSnapshot], burn: &Burn, now: AppleTime) -> Vec<AccountSnapshot> {
    let slots: Vec<usize> = ranked
        .iter()
        .enumerate()
        .filter(|(_, a)| a.kind() == Provider::Claude && a.is_recommendable(now))
        .map(|(i, _)| i)
        .collect();
    if slots.len() <= 1 {
        return ranked.to_vec();
    }
    let mut keyed: Vec<(usize, AccountSnapshot, f64)> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| (i, ranked[*slot].clone(), lasts_for(&ranked[*slot], burn, now).unwrap_or(-1.0)))
        .collect();
    keyed.sort_by(|x, y| {
        if x.2 != y.2 {
            y.2.partial_cmp(&x.2).unwrap_or(std::cmp::Ordering::Equal)
        } else {
            x.0.cmp(&y.0)
        }
    });
    let mut out = ranked.to_vec();
    for (slot, (_, row, _)) in slots.iter().zip(keyed.iter()) {
        out[*slot] = row.clone();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: AppleTime = 800_000_000.0;

    fn claude(email: &str) -> AccountSnapshot {
        AccountSnapshot {
            email: email.to_string(),
            nickname: email.split('@').next().unwrap_or(email).chars().take(6).collect(),
            plan: "max".to_string(),
            tier: None,
            five_hour_pct: None,
            five_hour_resets_at: None,
            weekly_pct: None,
            weekly_resets_at: None,
            five_hour_reset: None,
            weekly_reset: None,
            scoped: vec![],
            captured_at: Some(T0 - 60.0),
            last_error: None,
            notified: Default::default(),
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

    /// The Swift selftest cases (CLI.swift:2044-2067) as golden references.
    #[test]
    fn live_seat_with_no_five_hour_still_has_a_pace() {
        let mut seat = claude("live@x");
        seat.captured_at = Some(T0 - 60.0);
        seat.weekly_pct = Some(75.0);
        seat.weekly_resets_at = Some(T0 + 6.0 * 86400.0);
        let burn = Burn { five_hour_per_hour: None, weekly_per_hour: Some(12.0), size: None };
        let lasts = lasts_for(&seat, &burn, T0).expect("a pace");
        // 25% left at 12%/h is about 2h.
        assert!((lasts - 25.0 / 12.0 * 3600.0).abs() < 60.0, "got {lasts}");
    }

    #[test]
    fn zero_burn_is_pace_unknown_not_lasts_forever() {
        let mut seat = claude("zero@x");
        seat.weekly_pct = Some(93.0);
        seat.weekly_resets_at = Some(T0 + 5.0 * 86400.0 + 12.0 * 3600.0);
        let burn = Burn { five_hour_per_hour: None, weekly_per_hour: Some(0.0), size: Some(20.0) };
        let lasts = lasts_for(&seat, &burn, T0);
        assert_eq!(lasts, None);
        assert_eq!(text(lasts), "pace unknown");
    }

    #[test]
    fn positive_burn_empties_before_reset_is_finite() {
        let mut seat = claude("finite@x");
        seat.weekly_pct = Some(93.0);
        seat.weekly_resets_at = Some(T0 + 5.0 * 86400.0 + 12.0 * 3600.0);
        let burn = Burn { five_hour_per_hour: None, weekly_per_hour: Some(12.0), size: None };
        let lasts = lasts_for(&seat, &burn, T0).expect("finite");
        assert!(lasts.is_finite());
        assert!((lasts - 7.0 / 12.0 * 3600.0).abs() < 60.0, "got {lasts}");
    }

    #[test]
    fn positive_burn_with_reset_first_is_infinite() {
        let mut seat = claude("reset@x");
        seat.weekly_pct = Some(10.0);
        seat.weekly_resets_at = Some(T0 + 3600.0);
        let burn = Burn { five_hour_per_hour: None, weekly_per_hour: Some(1.0), size: None };
        let lasts = lasts_for(&seat, &burn, T0);
        assert_eq!(lasts, Some(f64::INFINITY));
        assert_eq!(text(lasts), "lasts past its resets at this pace");
    }

    #[test]
    fn size_parses_from_the_tier() {
        let mut seat = claude("s@x");
        seat.tier = Some("default_claude_max_20x".to_string());
        assert_eq!(size_of(&seat), Some(20.0));
        seat.tier = Some("default_claude_max_5x".to_string());
        assert_eq!(size_of(&seat), Some(5.0));
        seat.tier = None;
        assert_eq!(size_of(&seat), None);
    }

    #[test]
    fn burn_needs_a_gap_and_a_rise() {
        let samples = vec![
            PaceSample { at: T0 - 1200.0, five_hour: None, weekly: Some(50.0), five_hour_resets_at: None, weekly_resets_at: Some(T0 + 500_000.0) },
            PaceSample { at: T0 - 60.0, five_hour: None, weekly: Some(62.0), five_hour_resets_at: None, weekly_resets_at: Some(T0 + 500_000.0) },
        ];
        let b = burn(&samples, None, T0).expect("a burn");
        assert!((b.weekly_per_hour.unwrap() - 12.0 / (1140.0 / 3600.0)).abs() < 0.01);
        // A window that went down has no burn.
        let down = vec![
            PaceSample { at: T0 - 1200.0, five_hour: None, weekly: Some(62.0), five_hour_resets_at: None, weekly_resets_at: Some(T0 + 500_000.0) },
            PaceSample { at: T0 - 60.0, five_hour: None, weekly: Some(50.0), five_hour_resets_at: None, weekly_resets_at: Some(T0 + 500_000.0) },
        ];
        assert!(burn(&down, None, T0).is_none());
    }

    #[test]
    fn a_moved_reset_means_no_burn() {
        // The reset moved between captures: the window refilled, so the rise
        // says nothing about the floor's pace.
        let samples = vec![
            PaceSample { at: T0 - 1200.0, five_hour: None, weekly: Some(90.0), five_hour_resets_at: None, weekly_resets_at: Some(T0 + 1000.0) },
            PaceSample { at: T0 - 60.0, five_hour: None, weekly: Some(95.0), five_hour_resets_at: None, weekly_resets_at: Some(T0 + 600_000.0) },
        ];
        assert!(burn(&samples, None, T0).is_none());
    }

    #[test]
    fn reorder_moves_longer_lasting_claude_seats_first() {
        // Recommendable needs every ranked window live, so both seats carry a
        // fresh 5h reading alongside the week; the ordering still turns on room.
        let mut short = claude("short@x");
        short.five_hour_pct = Some(80.0);
        short.five_hour_resets_at = Some(T0 + 4.0 * 3600.0);
        short.weekly_pct = Some(80.0);
        short.weekly_resets_at = Some(T0 + 6.0 * 86400.0);
        short.captured_at = Some(T0 - 60.0);
        let mut long = claude("long@x");
        long.five_hour_pct = Some(20.0);
        long.five_hour_resets_at = Some(T0 + 4.0 * 3600.0);
        long.weekly_pct = Some(20.0);
        long.weekly_resets_at = Some(T0 + 6.0 * 86400.0);
        long.captured_at = Some(T0 - 60.0);
        let burn = Burn { five_hour_per_hour: None, weekly_per_hour: Some(10.0), size: None };
        let ranked = vec![short.clone(), long.clone()];
        let out = reorder(&ranked, &burn, T0);
        assert_eq!(out[0].email, "long@x", "the seat with more room outlasts");
        assert_eq!(out[1].email, "short@x");
    }

    #[test]
    fn a_twenty_x_seat_scales_the_burn_down() {
        // The floor burns a 5x seat at 10%/h. On a 20x seat the same floor is
        // a quarter of that rate, so the seat lasts four times longer.
        let mut seat = claude("big@x");
        seat.tier = Some("max_20x".to_string());
        seat.weekly_pct = Some(50.0);
        seat.weekly_resets_at = Some(T0 + 6.0 * 86400.0);
        let burn = Burn { five_hour_per_hour: None, weekly_per_hour: Some(10.0), size: Some(5.0) };
        let lasts = lasts_for(&seat, &burn, T0).expect("finite");
        // scaled rate = 10 * 5/20 = 2.5%/h; 50% left is 20h.
        assert!((lasts - 50.0 / 2.5 * 3600.0).abs() < 60.0, "got {lasts}");
    }
}
