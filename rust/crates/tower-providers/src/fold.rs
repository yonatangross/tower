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

/// Codex can put a weekly window in either slot. Match by duration only.
pub fn apply_codex_reading(snap: &mut AccountSnapshot, reading: &crate::codex::Reading, now: AppleTime) {
    snap.free_resets.clone_from(&reading.free_resets);
    let Some(limits) = &reading.limits else {
        // Nothing this answer measured survives, so nothing old is carried:
        // both windows are unknown and the refusal says why.
        if let Some(exhaustion) = &reading.exhaustion {
            snap.five_hour_pct = None;
            snap.five_hour_resets_at = None;
            snap.weekly_pct = None;
            snap.weekly_resets_at = None;
            snap.credit_balance = None;
            snap.captured_at = Some(reading.captured_at.max(now));
            snap.last_error = Some(exhaustion.message.clone());
        }
        return;
    };
    // The windows come from this answer alone. A window it does not carry is
    // unknown, whatever an earlier capture said.
    snap.plan = limits.plan_type.clone().unwrap_or_else(|| snap.plan.clone());
    let window = |minutes| {
        [limits.primary.as_ref(), limits.secondary.as_ref()]
            .into_iter()
            .flatten()
            .find(|w| w.window_minutes == Some(minutes))
    };
    let five = window(300);
    let week = window(10080);
    snap.five_hour_pct = five.and_then(|w| w.used_percent);
    snap.five_hour_resets_at = five.and_then(|w| w.reset_date());
    snap.weekly_pct = week.and_then(|w| w.used_percent);
    snap.weekly_resets_at = week.and_then(|w| w.reset_date());
    snap.credit_balance = limits.credits.as_ref().and_then(|c| c.balance.clone());
    snap.captured_at = Some(reading.captured_at.max(now));
    snap.last_error = None;
    if let Some(exhaustion) = &reading.exhaustion {
        // A named refusal is the plan saying spent: every window this answer
        // carries pins at 100 and reopens no earlier than the refusal says.
        for (pct, resets) in [
            (&mut snap.five_hour_pct, &mut snap.five_hour_resets_at),
            (&mut snap.weekly_pct, &mut snap.weekly_resets_at),
        ] {
            if pct.is_some() {
                *pct = Some(100.0);
                *resets = resets.or(exhaustion.resets_at);
            }
        }
        // Credit beside a spent plan reads as still usable.
        snap.credit_balance = None;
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
            free_resets: None,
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
    fn free_reset_summary_survives_fold_without_wire_identifiers() {
        let mut s = snap();
        let mut wire = serde_json::json!({"id":2,"result":{
            "rateLimits":{"primary":{"usedPercent":42}},
            "rateLimitResetCredits":{"availableCount":3,"credits":[
                {"id":"omit-this","title":"omit-this","resetType":"codexRateLimits","status":"available","expiresAt":1800000000},
                {"resetType":"futureType","status":"futureState","expiresAt":null}
            ]}
        }});
        let mut apply = |wire: &serde_json::Value| {
            let reading = crate::codex::parse(&serde_json::to_vec(wire).unwrap(), NOW).unwrap();
            apply_codex_reading(&mut s, &reading, NOW);
            serde_json::to_value(&s).unwrap()
        };
        let row = apply(&wire);
        let summary = &row["freeResets"];
        assert_eq!(summary["availableCount"], 3);
        assert_eq!(summary["credits"][0]["expiresAt"], 1800000000);
        assert_eq!(summary["credits"][1]["resetType"], "unknown");
        assert_eq!(summary["credits"][1]["status"], "unknown");
        assert!(!row.to_string().contains("omit-this"));
        for missing in [serde_json::Value::Null, serde_json::json!({"availableCount":-1}), serde_json::json!({})] {
            wire["result"]["rateLimitResetCredits"] = missing;
            assert!(apply(&wire).get("freeResets").is_none());
        }
        wire["result"]["rateLimitResetCredits"] = serde_json::json!({"availableCount":0,"credits":null});
        assert_eq!(apply(&wire)["freeResets"]["availableCount"], 0);
        wire["result"].as_object_mut().unwrap().remove("rateLimitResetCredits");
        assert!(apply(&wire).get("freeResets").is_none());
    }

    fn previous_codex_snapshot() -> AccountSnapshot {
        let mut s = snap();
        s.five_hour_pct = Some(17.0);
        s.five_hour_resets_at = Some(NOW + 17.0);
        s.weekly_pct = Some(23.0);
        s.weekly_resets_at = Some(NOW + 23.0);
        s
    }

    #[test]
    fn codex_weekly_primary_clears_old_short_window() {
        let line = br#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":10080,"resetsAt":2000000000},"secondary":null}}}"#;
        let reading = crate::codex::parse(line, NOW).unwrap();
        let mut s = previous_codex_snapshot();
        apply_codex_reading(&mut s, &reading, NOW);
        assert_eq!((s.five_hour_pct, s.five_hour_resets_at), (None, None));
        assert_eq!(s.weekly_pct, Some(42.0));
        assert_eq!(s.weekly_resets_at, Some(2_000_000_000.0 - tower_core::APPLE_EPOCH_OFFSET));
    }

    #[test]
    fn codex_unrecognized_duration_clears_old_windows() {
        for line in [
            br#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":42,"resetsAt":2000000000}}}}"#.as_slice(),
            br#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":1440,"resetsAt":2000000000}}}}"#.as_slice(),
        ] {
            let reading = crate::codex::parse(line, NOW).unwrap();
            let mut s = previous_codex_snapshot();
            apply_codex_reading(&mut s, &reading, NOW);
            assert_eq!((s.five_hour_pct, s.five_hour_resets_at), (None, None));
            assert_eq!((s.weekly_pct, s.weekly_resets_at), (None, None));
        }
    }

    #[test]
    fn codex_maps_both_durations() {
        let mut reading = crate::codex::Reading {
            free_resets: None,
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
        for _ in 0..2 {
            let mut s = previous_codex_snapshot();
            apply_codex_reading(&mut s, &reading, NOW);
            assert_eq!(s.five_hour_resets_at, Some(NOW + 3600.0));
            assert_eq!(s.weekly_resets_at, Some(NOW + 86_400.0));
            assert_eq!(s.five_hour_pct, Some(72.0));
            assert_eq!(s.weekly_pct, Some(10.0));
            assert_eq!(s.credit_balance.as_deref(), Some("12.50"));
            assert_eq!(s.plan, "pro");
            let limits = reading.limits.as_mut().unwrap();
            std::mem::swap(&mut limits.primary, &mut limits.secondary);
        }
    }

    fn exhausted(message: &str) -> crate::codex::Reading {
        crate::codex::Reading {
            free_resets: None,
            limits: None,
            exhaustion: Some(crate::codex::Exhaustion {
                resets_at: Some(NOW + 3600.0),
                message: message.into(),
            }),
            captured_at: NOW,
        }
    }

    /// The review's replay: an earlier capture left 18% weekly, then the live
    /// answer carries only the primary window and a named refusal.
    #[test]
    fn a_refusal_folds_the_windows_of_this_answer_not_the_old_row() {
        let line = br#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":1800000000},"rateLimitReachedType":"usage_limit_reached"}}}"#;
        let reading = crate::codex::parse(line, NOW).expect("a refusal is a reading");
        let mut s = snap();
        s.five_hour_pct = Some(30.0);
        s.weekly_pct = Some(18.0);
        s.weekly_resets_at = Some(NOW + 999.0);
        apply_codex_reading(&mut s, &reading, NOW);
        assert_eq!(s.five_hour_pct, Some(100.0));
        assert_eq!(s.weekly_pct, None, "this answer had no weekly window: unknown, not 100 and not 18");
        assert_eq!(s.weekly_resets_at, None);
        assert!(s.last_error.as_deref().unwrap().contains("usage limit reached"));
    }

    #[test]
    fn a_refusal_without_windows_carries_nothing_old() {
        let mut s = snap();
        s.five_hour_pct = Some(40.0);
        s.weekly_pct = Some(88.0);
        s.credit_balance = Some("12.50".into());
        apply_codex_reading(&mut s, &exhausted("usage limit reached"), NOW);
        assert_eq!((s.five_hour_pct, s.weekly_pct), (None, None), "unknown, never 100 and never the old number");
        assert_eq!(s.credit_balance, None);
        assert_eq!(s.last_error.as_deref(), Some("usage limit reached"));
    }

}
