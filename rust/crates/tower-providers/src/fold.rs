//! Folding probe readings into store snapshots.
//!
//! The pure heart of the refresh engine: given what a probe answered, write the
//! snapshot fields every consumer already reads. Network, keychain and roster
//! enumeration live outside; this module is the tested mapping.

use tower_core::{AccountSnapshot, AppleTime, ScopedLimit};

use crate::claude::{parse_iso_date, UsageResponse};

/// One successful Claude usage fetch, folded. Mirrors the Swift roster apply:
/// utilization lands in the percent fields verbatim, resets parse through the
/// 6-fractional-digit ISO reader, and only `weekly_scoped` limit entries become
/// scoped rows - other kinds are not quota the operator can act on.
pub fn apply_claude_usage(
    snap: &mut AccountSnapshot,
    usage: &UsageResponse,
    subscription_type: &str,
    rate_limit_tier: Option<&str>,
    now: AppleTime,
) {
    snap.plan = subscription_type.to_string();
    snap.tier = rate_limit_tier.map(str::to_string);
    snap.five_hour_pct = usage.five_hour.as_ref().and_then(|w| w.utilization);
    snap.five_hour_resets_at = usage
        .five_hour
        .as_ref()
        .and_then(|w| w.resets_at.as_deref())
        .and_then(parse_iso_date);
    snap.weekly_pct = usage.seven_day.as_ref().and_then(|w| w.utilization);
    snap.weekly_resets_at = usage
        .seven_day
        .as_ref()
        .and_then(|w| w.resets_at.as_deref())
        .and_then(parse_iso_date);
    snap.scoped = usage
        .limits
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|limit| {
            if limit.kind.as_deref() != Some("weekly_scoped") {
                return None;
            }
            let label = limit
                .scope
                .as_ref()?
                .model
                .as_ref()?
                .display_name
                .clone()?;
            let percent = limit.percent?;
            Some(ScopedLimit {
                label,
                percent: Some(percent),
                resets_at: limit.resets_at.as_deref().and_then(parse_iso_date),
                reset: None,
            })
        })
        .collect();
    snap.captured_at = Some(now);
    snap.last_error = None;
}

/// One Cursor dashboard reading, folded. The percentage lands in `weekly_pct`
/// because that is the field every existing consumer already reads: trust,
/// effective, ranking, resting and thresholds all work unchanged. The row
/// renders the named scopes directly, while `weekly_pct` stays the conservative
/// aggregate for ranking. `five_hour_pct` stays nil: Cursor has no 5h window.
pub fn apply_cursor_reading(snap: &mut AccountSnapshot, reading: &crate::cursor::Reading, now: AppleTime) {
    snap.plan = reading.plan.clone();
    snap.five_hour_pct = None;
    snap.five_hour_resets_at = None;
    snap.weekly_pct = reading.binding_pct();
    snap.weekly_resets_at = reading.period_resets_at;
    snap.scoped = vec![
        ScopedLimit {
            label: "Cursor Models".to_string(),
            percent: reading.valid_cursor_models_pct(),
            resets_at: reading.period_resets_at,
            reset: None,
        },
        ScopedLimit {
            label: "Other Models".to_string(),
            percent: reading.valid_other_models_pct(),
            resets_at: reading.period_resets_at,
            reset: None,
        },
    ];
    snap.captured_at = Some(now);
    snap.last_error = if reading.binding_pct().is_none() {
        Some("Cursor did not return two valid dashboard pool percentages".to_string())
    } else {
        None
    };
    // Model-rate costs are neither billable spend nor a usage-pool balance. Do
    // not preserve the old synthetic dollars when a fresh dashboard reading arrives.
    snap.credit_balance = None;
}

/// One OpenRouter balance observation, folded. Keeping the timestamp inside
/// the fold makes the two facts inseparable: a row with a cash value but no
/// capture time is worse than no row, because downstream freshness gates cannot
/// tell whether it is usable evidence.
pub fn apply_openrouter_budget(snap: &mut AccountSnapshot, budget: &crate::openrouter::Budget, now: AppleTime) {
    snap.plan = "balance".to_string();
    snap.tier = None;
    snap.five_hour_pct = None;
    snap.five_hour_resets_at = None;
    snap.weekly_pct = None;
    snap.weekly_resets_at = None;
    snap.scoped = vec![];
    snap.credit_balance = None;
    snap.balance_usd = Some(budget.available());
    snap.available_pct = Some(budget.available_pct());
    snap.captured_at = Some(now);
    snap.last_error = None;
}

/// One Codex reading with limits, folded. The primary window is the 5-hour
/// quota, the secondary the weekly one; both land in the fields every consumer
/// already reads, and a prepaid credit balance rides along as text.
pub fn apply_codex_reading(snap: &mut AccountSnapshot, reading: &crate::codex::Reading, now: AppleTime) {
    if let Some(limits) = &reading.limits {
        snap.plan = limits
            .plan_type
            .clone()
            .unwrap_or_else(|| snap.plan.clone());
        snap.five_hour_pct = limits.primary.as_ref().and_then(|w| w.used_percent);
        snap.five_hour_resets_at = limits.primary.as_ref().and_then(|w| w.reset_date());
        snap.weekly_pct = limits.secondary.as_ref().and_then(|w| w.used_percent);
        snap.weekly_resets_at = limits.secondary.as_ref().and_then(|w| w.reset_date());
        snap.credit_balance = limits.credits.as_ref().and_then(|c| c.balance.clone());
        snap.captured_at = Some(reading.captured_at.max(now));
        snap.last_error = None;
    } else if let Some(exhaustion) = &reading.exhaustion {
        // A named refusal is the plan saying spent: every window this row has
        // a reading for pins at 100, so the seat rests until the refusal's own
        // reopen instant. A window it never read stays unknown, never 100.
        if snap.five_hour_pct.is_some() {
            snap.five_hour_pct = Some(100.0);
            snap.five_hour_resets_at = exhaustion.resets_at;
        }
        if snap.weekly_pct.is_some() {
            snap.weekly_pct = Some(100.0);
            snap.weekly_resets_at = exhaustion.resets_at;
        }
        // A spent plan says nothing about prepaid credit, and credit beside a
        // spent window reads as still usable.
        snap.credit_balance = None;
        snap.captured_at = Some(reading.captured_at.max(now));
        snap.last_error = Some(exhaustion.message.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::{LimitEntry, LimitScope, ModelRef, UsageWindow};

    fn snap() -> AccountSnapshot {
        AccountSnapshot {
            email: "t@example.com".into(),
            nickname: "t".into(),
            plan: "?".into(),
            tier: None,
            five_hour_pct: None,
            five_hour_resets_at: None,
            weekly_pct: None,
            weekly_resets_at: None,
            five_hour_reset: None,
            weekly_reset: None,
            scoped: vec![],
            captured_at: None,
            last_error: Some("needs login".into()),
            notified: Default::default(),
            provider: None,
            credit_balance: None,
            balance_usd: None,
            available_pct: None,
            crossing: None,
            model: None,
            source: None,
            read_at: None,
        }
    }

    const NOW: AppleTime = 1_000_000.0;

    #[test]
    fn claude_fold_maps_windows_and_scoped_only() {
        let usage = UsageResponse {
            five_hour: Some(UsageWindow {
                utilization: Some(12.0),
                resets_at: Some("2026-07-25T04:00:00.000000+00:00".into()),
            }),
            seven_day: Some(UsageWindow {
                utilization: Some(41.0),
                resets_at: Some("2026-07-31T00:00:00+00:00".into()),
            }),
            seven_day_opus: None,
            seven_day_sonnet: None,
            limits: Some(vec![
                LimitEntry {
                    kind: Some("weekly_scoped".into()),
                    group: None,
                    percent: Some(88.0),
                    severity: None,
                    resets_at: Some("2026-07-28T00:00:00Z".into()),
                    is_active: Some(true),
                    scope: Some(LimitScope {
                        model: Some(ModelRef {
                            display_name: Some("Fable".into()),
                        }),
                    }),
                },
                LimitEntry {
                    kind: Some("other_kind".into()),
                    group: None,
                    percent: Some(50.0),
                    severity: None,
                    resets_at: None,
                    is_active: None,
                    scope: Some(LimitScope {
                        model: Some(ModelRef {
                            display_name: Some("Ignore".into()),
                        }),
                    }),
                },
            ]),
        };
        let mut s = snap();
        apply_claude_usage(&mut s, &usage, "max", Some("tier1"), NOW);
        assert_eq!(s.five_hour_pct, Some(12.0));
        assert_eq!(s.weekly_pct, Some(41.0));
        assert!(s.five_hour_resets_at.is_some());
        assert_eq!(s.plan, "max");
        assert_eq!(s.tier.as_deref(), Some("tier1"));
        assert_eq!(s.scoped.len(), 1, "only weekly_scoped entries fold in");
        assert_eq!(s.scoped[0].label, "Fable");
        assert_eq!(s.captured_at, Some(NOW));
        assert_eq!(s.last_error, None);
    }

    #[test]
    fn cursor_fold_puts_binding_in_weekly_and_scopes_named() {
        let reading = crate::cursor::Reading {
            email: "c@example.com".into(),
            plan: "pro".into(),
            cursor_models_pct: Some(22.0),
            other_models_pct: Some(41.0),
            period_resets_at: Some(NOW + 86_400.0),
        };
        let mut s = snap();
        apply_cursor_reading(&mut s, &reading, NOW);
        assert_eq!(s.weekly_pct, Some(41.0), "the tighter pool wins");
        assert_eq!(s.five_hour_pct, None);
        assert_eq!(s.scoped.len(), 2);
        assert_eq!(s.scoped[0].label, "Cursor Models");
        assert_eq!(s.scoped[1].percent, Some(41.0));
        assert_eq!(s.last_error, None);
    }

    #[test]
    fn cursor_fold_marks_single_pool_rows() {
        let reading = crate::cursor::Reading {
            email: "c@example.com".into(),
            plan: "pro".into(),
            cursor_models_pct: Some(22.0),
            other_models_pct: None,
            period_resets_at: None,
        };
        let mut s = snap();
        apply_cursor_reading(&mut s, &reading, NOW);
        assert_eq!(s.weekly_pct, None);
        assert!(s.last_error.is_some(), "one pool is not rankable evidence");
    }

    #[test]
    fn openrouter_fold_is_balance_not_quota() {
        let mut s = snap();
        apply_openrouter_budget(&mut s, &crate::openrouter::Budget { spent: 4.8, limit: 20.0 }, NOW);
        assert_eq!(s.balance_usd, Some(15.20));
        assert_eq!(s.available_pct, Some(76.0));
        assert_eq!(s.weekly_pct, None, "money is never quota");
        assert_eq!(s.plan, "balance");
    }

    #[test]
    fn codex_fold_maps_primary_to_five_hour() {
        let reading = crate::codex::Reading {
            limits: Some(crate::codex::RateLimits {
                primary: Some(crate::codex::Window {
                    used_percent: Some(72.0),
                    window_minutes: Some(300),
                    resets_at: Some(NOW + 3600.0),
                }),
                secondary: Some(crate::codex::Window {
                    used_percent: Some(10.0),
                    window_minutes: Some(10080),
                    resets_at: Some(NOW + 86_400.0),
                }),
                credits: Some(crate::codex::Credits {
                    has_credits: Some(true),
                    unlimited: Some(false),
                    balance: Some("12.50".into()),
                }),
                plan_type: Some("pro".into()),
            }),
            exhaustion: None,
            captured_at: NOW,
        };
        let mut s = snap();
        apply_codex_reading(&mut s, &reading, NOW);
        assert_eq!(s.five_hour_pct, Some(72.0));
        assert_eq!(s.weekly_pct, Some(10.0));
        assert_eq!(s.credit_balance.as_deref(), Some("12.50"));
        assert_eq!(s.plan, "pro");
    }

    fn exhausted(message: &str) -> crate::codex::Reading {
        crate::codex::Reading {
            limits: None,
            exhaustion: Some(crate::codex::Exhaustion {
                resets_at: Some(NOW + 3600.0),
                message: message.into(),
            }),
            captured_at: NOW,
        }
    }

    #[test]
    fn codex_exhaustion_pins_the_windows_it_has_read_at_hundred() {
        let mut s = snap();
        s.five_hour_pct = Some(40.0);
        s.weekly_pct = Some(88.0);
        s.credit_balance = Some("12.50".into());
        apply_codex_reading(&mut s, &exhausted("Codex weekly limit"), NOW);
        assert_eq!((s.five_hour_pct, s.weekly_pct), (Some(100.0), Some(100.0)));
        assert_eq!(s.weekly_resets_at, Some(NOW + 3600.0));
        assert_eq!(s.last_error.as_deref(), Some("Codex weekly limit"));
        assert_eq!(s.credit_balance, None, "credit beside a spent plan reads as usable");
    }

    #[test]
    fn codex_exhaustion_never_invents_a_window_it_never_read() {
        let mut s = snap();
        s.weekly_pct = Some(88.0);
        apply_codex_reading(&mut s, &exhausted("Codex weekly limit"), NOW);
        assert_eq!(s.weekly_pct, Some(100.0));
        assert_eq!((s.five_hour_pct, s.five_hour_resets_at), (None, None), "unknown, never a number");

        let mut fresh = snap();
        apply_codex_reading(&mut fresh, &exhausted("usage limit reached"), NOW);
        assert_eq!((fresh.five_hour_pct, fresh.weekly_pct), (None, None));
        assert_eq!(fresh.last_error.as_deref(), Some("usage limit reached"));
    }

}
