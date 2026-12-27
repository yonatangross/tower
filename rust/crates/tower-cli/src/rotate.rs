//! `tower rotate`: an advisory manual-login plan.
//!
//! Claude Code has one machine-global Keychain credential, so a shell command
//! cannot bind a particular pane to a seat. The operator must run `/login` in
//! that pane and choose the named Chrome profile. This command prints the plan;
//! it never switches anything.

use std::collections::{HashMap, HashSet};
use tower_core::{
    advise, age_of, partition, AccountSnapshot, Advice, AppleTime, ChromeProfileHint, Provider,
    RestRule, SWITCH_THRESHOLD_DEFAULT_PCT,
};

pub struct RotateReport {
    pub code: i32,
    pub lines: Vec<String>,
}

fn pad(s: &str, width: usize) -> String {
    if s.len() >= width {
        s.to_string()
    } else {
        format!("{s:<width$}")
    }
}

fn seat_line(seat: &AccountSnapshot, profile: Option<&ChromeProfileHint>, now: AppleTime) -> String {
    let room = seat
        .room_pct(now)
        .map(|r| format!("{}%", r.round() as i64))
        .unwrap_or_else(|| "0%".to_string());
    let suffix = if seat.is_over_cap(now) {
        seat.used_pct(now)
            .map(|u| format!(" over cap ({}% used)", u.round() as i64))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!(
        "  {}{}{}{}{}{}",
        pad(&seat.nickname, 10),
        pad(&room, 8),
        pad(&age_of(seat.captured_at, now), 15),
        pad(profile.map(|p| p.display_name.as_str()).unwrap_or("-"), 20),
        profile
            .and_then(|p| p.chooser_email.clone())
            .unwrap_or_else(|| "—".to_string()),
        suffix
    )
}

/// Pure rendering makes the one clock read in `rotate()` testable and ensures
/// every freshness decision, displayed age, and ordering decision uses the same
/// instant.
pub fn rotate_report(
    accounts: &[AccountSnapshot],
    switch_profiles: &HashMap<String, ChromeProfileHint>,
    now: AppleTime,
) -> RotateReport {
    let mapped: Vec<AccountSnapshot> = accounts
        .iter()
        .filter(|a| a.kind() == Provider::Claude && switch_profiles.contains_key(&a.email))
        .cloned()
        .collect();
    if mapped.is_empty() {
        return RotateReport {
            code: 1,
            lines: vec![
                "  No Claude seat has a known Chrome profile; no login plan was made.".to_string(),
            ],
        };
    }

    let (active, _) = partition(&mapped, RestRule::Capped, now, None);

    let mut lines = vec![
        String::new(),
        "  ↻ TOWER ROTATE — MANUAL LOGIN PLAN".to_string(),
        format!("  {}", "─".repeat(70)),
        "  USABLE CLAUDE SEATS (current captures only)".to_string(),
        format!(
            "  {}{}{}{}Google account",
            pad("seat", 10),
            pad("room", 8),
            pad("snapshot age", 15),
            pad("Chrome profile", 20)
        ),
    ];
    for seat in &active {
        lines.push(seat_line(seat, switch_profiles.get(&seat.email), now));
    }

    let mut unknown: Vec<&AccountSnapshot> = mapped
        .iter()
        .filter(|s| !s.is_recommendable(now))
        .collect();
    unknown.sort_by(|a, b| AccountSnapshot::ranked(a, b, now));
    if !unknown.is_empty() {
        lines.push("  UNKNOWN USAGE (excluded from room and next)".to_string());
        for seat in unknown {
            let state = if let Some(cause) = seat.resting_cause() {
                if seat.captured_at.is_none() {
                    cause.to_string()
                } else {
                    format!("{} · {}", cause, age_of(seat.captured_at, now))
                }
            } else if seat.captured_at.is_none() {
                "never captured".to_string()
            } else {
                format!("unknown since {}", age_of(seat.captured_at, now))
            };
            let label = switch_profiles
                .get(&seat.email)
                .map(|p| p.label())
                .unwrap_or_else(|| "-".to_string());
            lines.push(format!("  {}  {}  {}", seat.nickname, state, label));
        }
    }
    if active.is_empty() {
        lines.push("  Every Claude seat with a known Chrome profile is resting or unknown.".to_string());
        lines.push("  No login was attempted.".to_string());
        return RotateReport { code: 1, lines };
    }

    // `advise` independently limits the manual plan to a fresh, profiled target.
    // rotate knows no active seat by design, so the answer is always
    // ActiveUnknown; the roomiest seat it names is still the right manual-login
    // candidate.
    let profile_set: HashSet<String> = switch_profiles.keys().cloned().collect();
    let advice = advise(
        None,
        &mapped,
        &profile_set,
        SWITCH_THRESHOLD_DEFAULT_PCT,
        RestRule::Capped,
        now,
        None,
    );
    let candidate_nick = match &advice {
        Advice::SwitchTo { nick, .. } | Advice::ActiveUnknown { nick, .. } => Some(nick.clone()),
        _ => None,
    };
    let planned = candidate_nick.and_then(|nick| {
        let seat = active.iter().find(|s| s.nickname == nick)?;
        let profile = switch_profiles.get(&seat.email)?;
        Some((seat, profile))
    });
    if let Some((seat, profile)) = planned {
        lines.push(String::new());
        lines.push("  Manual login plan — this command did not switch anything:".to_string());
        lines.extend(login_plan(seat, profile));
    } else {
        lines.push(String::new());
        lines.push(
            "  No fresh seat can be recommended for manual login; stale rows are cached only."
                .to_string(),
        );
    }
    lines.push(String::new());
    RotateReport { code: 0, lines }
}

pub fn login_plan(seat: &AccountSnapshot, profile: &ChromeProfileHint) -> Vec<String> {
    let second = if let Some(chooser) = &profile.chooser_email {
        format!(
            "  2. Choose Chrome profile \"{}\"; if Google shows an account chooser, select {}.",
            profile.display_name, chooser
        )
    } else {
        format!(
            "  2. Choose Chrome profile \"{}\" and sign in as {}.",
            profile.display_name, seat.email
        )
    };
    vec!["  1. In the target Claude Code pane, run /login.".to_string(), second]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: AppleTime = 1000.0;

    fn seat(nick: &str, five: Option<f64>, age_secs: f64) -> AccountSnapshot {
        AccountSnapshot {
            email: format!("{nick}@example.com"),
            nickname: nick.to_string(),
            plan: "max".to_string(),
            tier: None,
            five_hour_pct: five,
            five_hour_resets_at: Some(NOW + 3600.0),
            weekly_pct: five,
            weekly_resets_at: Some(NOW + 86_400.0),
            five_hour_reset: None,
            weekly_reset: None,
            scoped: vec![],
            captured_at: Some(NOW - age_secs),
            last_error: None,
            notified: std::collections::HashMap::new(),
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

    fn profiles(emails: &[&str]) -> HashMap<String, ChromeProfileHint> {
        emails
            .iter()
            .map(|e| {
                (
                    e.to_string(),
                    ChromeProfileHint {
                        display_name: "WORK".to_string(),
                        chooser_email: None,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn no_profiles_no_plan() {
        let report = rotate_report(&[seat("a", Some(10.0), 60.0)], &HashMap::new(), NOW);
        assert_eq!(report.code, 1);
        assert!(report.lines[0].contains("No Claude seat"));
    }

    #[test]
    fn plan_names_roomiest_fresh_seat() {
        let accounts = vec![seat("busy", Some(90.0), 60.0), seat("cool", Some(10.0), 60.0)];
        let profs = profiles(&["busy@example.com", "cool@example.com"]);
        let report = rotate_report(&accounts, &profs, NOW);
        assert_eq!(report.code, 0);
        let text = report.lines.join("\n");
        assert!(text.contains("cool"), "plan should name the roomiest seat:\n{text}");
        assert!(text.contains("/login"));
        assert!(text.contains("sign in as cool@example.com"));
    }

    #[test]
    fn stale_seat_is_unknown_not_room() {
        // 20 minutes old is past the 15-minute freshness TTL.
        let accounts = vec![seat("stale", Some(5.0), 1200.0), seat("fresh", Some(50.0), 30.0)];
        let profs = profiles(&["stale@example.com", "fresh@example.com"]);
        let report = rotate_report(&accounts, &profs, NOW);
        let text = report.lines.join("\n");
        assert!(text.contains("UNKNOWN USAGE"), "stale row must be quarantined:\n{text}");
        assert!(text.contains("fresh"));
    }

    #[test]
    fn all_resting_no_login() {
        let mut capped = seat("cap", Some(99.0), 30.0);
        capped.weekly_pct = Some(99.0);
        capped.five_hour_pct = Some(99.0);
        let accounts = vec![capped];
        let profs = profiles(&["cap@example.com"]);
        let report = rotate_report(&accounts, &profs, NOW);
        assert_eq!(report.code, 1);
        assert!(report.lines.join("\n").contains("No login was attempted"));
    }

    #[test]
    fn chooser_row_in_plan_when_multi_account() {
        let seat = seat("cool", Some(10.0), 60.0);
        let hint = ChromeProfileHint {
            display_name: "WORK".to_string(),
            chooser_email: Some("cool@example.com".to_string()),
        };
        let lines = login_plan(&seat, &hint);
        assert!(lines[1].contains("account chooser"));
        assert!(lines[1].contains("cool@example.com"));
    }
}
