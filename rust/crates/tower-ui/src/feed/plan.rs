//! The headline and the chart share one decision, made from one verified login.
//! A recommendation is not a projection of how long a different login will last.
use super::*;
use tower_core::advice::{no_better, SWITCH_THRESHOLD_DEFAULT_PCT};
use tower_core::pace::{self, Burn};

pub(super) struct Plan<'a> {
    pub verdict: &'static str,
    pub sentence: String,
    pub detail: String,
    pub target: Option<&'a AccountSnapshot>,
    pub forecast: Option<Forecast>,
}

impl Plan<'_> {
    fn plain(verdict: &'static str, sentence: String, detail: &str) -> Self {
        Self {
            verdict,
            sentence,
            detail: detail.into(),
            target: None,
            forecast: None,
        }
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub day: usize,
    pub label: String,
    pub reaches_reset: bool,
    pub next_day: Option<usize>,
    pub through_week: bool,
}

/// Do not let an old span describe a new capture, or a clock-derived zero
/// masquerade as a reading. A zero rate cannot project future usage.
fn measured(a: &AccountSnapshot, samples: &[PaceSample], now: AppleTime) -> Option<Burn> {
    let captured = a.captured_at?;
    let latest = samples
        .iter()
        .filter(|s| s.at <= now)
        .max_by(|x, y| x.at.total_cmp(&y.at))?;
    if (latest.at - captured).abs() > 1.0
        || latest.weekly != a.weekly_pct
        || latest.five_hour != a.five_hour_pct
    {
        return None;
    }
    // Reuse the core rate calculation, but require reset evidence at both
    // ends before drawing a route across the calendar.
    let oldest = samples
        .iter()
        .filter(|s| (pace::MINIMUM_GAP..=pace::SPAN).contains(&(latest.at - s.at)))
        .min_by(|x, y| x.at.total_cmp(&y.at))?;
    let mut burn = pace::burn(&[oldest.clone(), latest.clone()], pace::size_of(a), now)?;
    let valid = |rate: &mut Option<f64>, reset: Option<f64>, sample_reset: Option<f64>| {
        if !rate.is_some_and(|n| n.is_finite() && n > 0.0)
            || !reset
                .zip(sample_reset)
                .is_some_and(|(t, s)| t > now && (s - t).abs() <= 60.0)
        {
            *rate = None;
        }
    };
    valid(
        &mut burn.weekly_per_hour,
        a.weekly_resets_at,
        oldest.weekly_resets_at.and(latest.weekly_resets_at),
    );
    valid(
        &mut burn.five_hour_per_hour,
        a.five_hour_resets_at,
        oldest.five_hour_resets_at.and(latest.five_hour_resets_at),
    );
    (burn.weekly_per_hour.is_some() || burn.five_hour_per_hour.is_some()).then_some(burn)
}

/// Measure from capture time. Repainting a cached reading must not keep moving
/// its predicted cutoff forward, or turn a missed cutoff into a safe reset.
fn projection(a: &AccountSnapshot, burn: &Burn, now: AppleTime) -> Option<(AppleTime, bool)> {
    let captured = a.captured_at?;
    // An immediate cutoff can be known even when only one window has a
    // useful rate. A claim about lasting to the weekly reset needs more.
    let duration = pace::lasts_for(a, burn, captured)?;
    let end = coverage(a, burn, captured, now, false)
        .map_or(captured + duration, |t| t.min(captured + duration));
    if end <= now {
        return None;
    }
    if let Some(reset) = a
        .weekly_resets_at
        .filter(|t| *t <= now + WEEK_SECONDS && *t <= end)
    {
        burn.weekly_per_hour?;
        // A short window may still bind before the week refills.
        burn.five_hour_per_hour?;
        return Some((reset, true));
    }
    (end < now + WEEK_SECONDS).then_some((end, false))
}

/// Project a weekly allowance across at most one refill. Freshness is
/// checked at decision time, never at the future handoff. Extrapolating to
/// another account requires both plan sizes. A measured short limit may
/// shorten the route, but never extend it.
fn coverage(
    a: &AccountSnapshot,
    rate: &Burn,
    start: AppleTime,
    now: AppleTime,
    other: bool,
) -> Option<AppleTime> {
    let ratio = if other {
        rate.size? / pace::size_of(a)?
    } else {
        1.0
    };
    let weekly = rate.weekly_per_hour? * ratio;
    let reset = a.weekly_resets_at?;
    if reset <= start {
        return None;
    }
    let empty = start + (100.0 - a.weekly_pct?) * 3600.0 / weekly;
    let mut end = if empty < reset {
        empty
    } else {
        reset + 100.0 * 3600.0 / weekly
    };
    if let Some(short) = rate.five_hour_per_hour {
        let short_rate = short * ratio;
        let short_reset = a.five_hour_resets_at?;
        if short_reset <= start {
            return None;
        }
        let short_empty = start + (100.0 - a.five_hour_pct?) * 3600.0 / short_rate;
        if short_empty < short_reset {
            end = end.min(short_empty);
        } else if short_rate > 100.0 / 5.0 {
            end = end.min(short_reset + 100.0 * 3600.0 / short_rate);
        }
    }
    Some(end.min(now + WEEK_SECONDS))
}

fn best_other<'a>(
    rows: &[&'a AccountSnapshot],
    active: &AccountSnapshot,
    used: f64,
    now: AppleTime,
    burn: Option<&Burn>,
) -> Option<&'a AccountSnapshot> {
    rows.iter()
        .copied()
        .filter(|a| {
            if a.email == active.email || a.weekly_pct.is_none() {
                return false;
            }
            let Some(other) = used_now(a, now) else {
                return false;
            };
            if other >= CAPPED_PCT || other >= used {
                return false;
            }
            if let Some(rate) = burn {
                if let (Some(current), Some(next)) = (
                    active
                        .captured_at
                        .and_then(|t| coverage(active, rate, t, now, false)),
                    coverage(a, rate, now, now, true),
                ) {
                    return next > current;
                }
            }
            !no_better(a, other, active, used, burn, now)
        })
        .min_by(|a, b| {
            used_now(a, now)
                .unwrap()
                .total_cmp(&used_now(b, now).unwrap())
                .then_with(|| {
                    a.weekly_resets_at
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b.weekly_resets_at.unwrap_or(f64::INFINITY))
                })
                .then_with(|| a.id().cmp(&b.id()))
        })
}

pub(super) fn decide<'a>(
    rows: &[&'a AccountSnapshot],
    active: Option<&'a AccountSnapshot>,
    samples: &[PaceSample],
    now: AppleTime,
) -> Plan<'a> {
    let Some(a) = active else {
        if rows.iter().any(|row| row.needs_retrust()) {
            return Plan::plain(
                "canttell",
                "Claude needs access".into(),
                "Press Re-trust beside the account you want to use.",
            );
        }
        return if rows.iter().any(|a| a.captured_at.is_some()) {
            Plan::plain(
                "canttell",
                "Claude login unknown".into(),
                "Refresh to check which account is in use.",
            )
        } else {
            Plan::plain(
                "canttell",
                "No Claude reading yet".into(),
                "Refresh to check your accounts.",
            )
        };
    };
    let nick = &a.nickname;
    if a.needs_login() {
        return if a.needs_retrust() {
            Plan::plain(
                "canttell",
                format!("{nick} needs access"),
                "Press Re-trust beside the account you want to use.",
            )
        } else {
            Plan::plain(
                "canttell",
                format!("Sign in to {nick} again"),
                "Use Sign in again to copy the Terminal command.",
            )
        };
    }
    let Some(used) = used_now(a, now) else {
        let text = match a.captured_at {
            Some(t) if now - t > FRESHNESS_TTL => {
                format!("{nick} was read {} ago", short_duration(now - t))
            }
            _ if a.weekly_pct.is_none() => format!("{nick}’s weekly usage is unknown"),
            _ => format!("{nick} has no current reading"),
        };
        return Plan::plain("canttell", text, "Refresh to check what’s left.");
    };
    let burn = measured(a, samples, now);
    let estimate = burn.as_ref().and_then(|b| projection(a, b, now));
    let runs_out = estimate.is_some_and(|(_, safe)| !safe);
    let needs_move =
        runs_out || (used >= SWITCH_THRESHOLD_DEFAULT_PCT && estimate.is_none()) || used >= 100.0;
    let target = needs_move
        .then(|| best_other(rows, a, used, now, burn.as_ref()))
        .flatten();
    let no_alternative = if rows.iter().any(|r| r.email != a.email)
        && !rows
            .iter()
            .any(|r| r.email != a.email && used_now(r, now).is_some())
    {
        "No other account has a current reading."
    } else {
        "No better account is ready."
    };
    let mut plan = if used >= 100.0 {
        let headline = if short_limit_only(a, Some(used)) {
            format!("{nick} hit the 5-hour limit")
        } else {
            format!("{nick} has run out")
        };
        Plan::plain("out", headline, no_alternative)
    } else if let Some((at, safe)) = estimate {
        let label = when(at, now);
        let mut p = if safe {
            Plan::plain(
                "yes",
                format!("Keep using {nick}"),
                &format!("At this pace, you’ll reach the {label} reset."),
            )
        } else {
            Plan::plain(
                "risk",
                format!("{nick} runs out around {label}"),
                no_alternative,
            )
        };
        let through_week = safe
            && burn
                .as_ref()
                .and_then(|b| coverage(a, b, a.captured_at?, now, false))
                .is_some_and(|end| end >= now + WEEK_SECONDS);
        p.forecast = Some(Forecast {
            through_week,
            day: day_index(at, now).min(7),
            label,
            reaches_reset: safe,
            next_day: None,
        });
        p
    } else {
        let text = if used == 0.0 {
            format!("{nick} is full")
        } else {
            format!("{nick} has {} left", percent(100.0 - used))
        };
        let detail = if a.five_hour_pct.is_none() {
            "Weekly reading only. 5-hour usage unknown."
        } else {
            "No forecast yet."
        };
        Plan::plain(
            if used >= CAPPED_PCT { "risk" } else { "yes" },
            text,
            detail,
        )
    };
    if let Some(other) = target {
        plan.verdict = "switch";
        plan.target = Some(other);
        if let (Some(forecast), Some((at, false)), Some(rate)) =
            (&mut plan.forecast, estimate, burn.as_ref())
        {
            if let Some(end) = coverage(other, rate, at, now, true) {
                forecast.next_day = Some(day_index(end, now).min(7));
                forecast.through_week = end >= now + WEEK_SECONDS;
            }
        }
        let through_week = plan.forecast.as_ref().is_some_and(|f| f.through_week);
        let amount = used_now(other, now).expect("a switch target has a reading");
        plan.detail = if amount == 0.0 {
            let count = rows
                .iter()
                .filter(|row| {
                    row.email != a.email
                        && used_now(row, now) == Some(0.0)
                        && row.weekly_pct.is_some()
                })
                .count();
            if count > 1 && through_week {
                format!("{count} full accounts should cover the week.")
            } else if through_week {
                format!("{} should cover the week.", other.nickname)
            } else if count > 1 {
                format!("{count} full accounts ready to use.")
            } else {
                format!("{} is full and ready to use.", other.nickname)
            }
        } else {
            format!("{} has {} left.", other.nickname, percent(100.0 - amount))
        };
    }
    plan
}
