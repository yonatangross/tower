//! One test per row of HEADLINES.md. The identifiers are invented store keys.
use super::tests::seat;
use super::*;

const NOW: f64 = 850_000_000.0;
const DAY: f64 = 86_400.0;

fn account(name: &str, used: f64) -> AccountSnapshot {
    let mut a = seat(name, name, Some(used), 3.0 * DAY, NOW);
    a.five_hour_pct = None;
    a.five_hour_resets_at = None;
    a
}

fn history(a: &AccountSnapshot, increase: f64) -> Vec<PaceSample> {
    [1.0, 0.0]
        .map(|n| PaceSample {
            at: a.captured_at.unwrap() - n * 3600.0,
            five_hour: None,
            weekly: a.weekly_pct.map(|used| used - increase * n),
            five_hour_resets_at: None,
            weekly_resets_at: a.weekly_resets_at,
        })
        .to_vec()
}

fn panel(rows: &[AccountSnapshot], active: &str, samples: &[PaceSample]) -> Feed {
    build_feed(rows, active, samples, vec![], NOW)
}

#[test]
fn forecast_before_reset_offers_full_account() {
    let rows = [account("Work", 76.0), account("Reserve", 0.0)];
    let feed = panel(&rows, "Work", &history(&rows[0], 8.0));
    assert!(
        feed.sentence.starts_with("Work runs out around "),
        "{}",
        feed.sentence
    );
    assert_eq!(feed.switch_target.as_deref(), Some("Reserve"));
    assert_eq!(feed.verdict, "switch");
}

#[test]
fn no_full_account_does_not_invent_a_reserve() {
    let rows = [account("Work", 76.0), account("Reserve", 92.0)];
    let feed = panel(&rows, "Work", &history(&rows[0], 8.0));
    assert!(feed.sentence.contains("runs out around"));
    assert!(feed.switch_target.is_none());
    assert_ne!(feed.verdict, "yes");
}

#[test]
fn no_reading_is_not_a_zero() {
    let feed = panel(&[], "", &[]);
    assert_eq!(feed.sentence, "No Claude reading yet");
    assert_eq!(feed.verdict, "canttell");
    assert!(feed.switch_target.is_none());
    assert_eq!(feed.freshness, "No reading yet");
}

#[test]
fn two_logins_do_not_hide_the_current_account() {
    let mut rows = [
        account("Work", 31.0),
        account("Studio", 0.0),
        account("Desk", 0.0),
    ];
    for a in &mut rows[1..] {
        a.last_error = Some(tower_core::snapshot::NEEDS_LOGIN_TEXT.into());
    }
    let feed = panel(&rows, "Work", &[]);
    assert_eq!(feed.sentence, "Work has 69% left");
    assert_eq!(feed.lanes.len(), 1);
    assert_eq!(feed.sign_ins.len(), 2);
    assert!(feed.switch_target.is_none());
}

#[test]
fn healthy_pace_reaches_reset() {
    let mut work = account("Work", 31.0);
    work.five_hour_pct = Some(11.0);
    work.five_hour_resets_at = Some(NOW + 7200.0);
    let mut samples = history(&work, 0.5);
    for (s, used) in samples.iter_mut().zip([9.0, 11.0]) {
        s.five_hour = Some(used);
        s.five_hour_resets_at = work.five_hour_resets_at;
    }
    let feed = panel(&[work, account("Reserve", 0.0)], "Work", &samples);
    assert_eq!(feed.sentence, "Keep using Work");
    assert!(feed.switch_target.is_none());
    assert_eq!(feed.verdict, "yes");
}

#[test]
fn new_login_replaces_the_old_recommendation() {
    let rows = [account("Work", 76.0), account("Reserve", 0.0)];
    let first = panel(&rows, "Work", &history(&rows[0], 8.0));
    assert_eq!(first.switch_target.as_deref(), Some("Reserve"));
    let next = panel(&rows, "Reserve", &[]);
    assert_eq!(next.sentence, "Reserve is full");
    assert_eq!(next.lanes[0].nick, "Reserve");
    assert!(next.switch_target.is_none());
}

#[test]
fn unknown_login_does_not_pick_the_first_row() {
    let rows = [account("Work", 33.0)];
    let feed = panel(&rows, "Missing", &[]);
    assert_eq!(feed.sentence, "Claude login unknown");
    assert_eq!(feed.verdict, "canttell");
    assert!(!feed.lanes.iter().any(|a| a.in_use));
}

#[test]
fn old_capture_beats_recent_poll() {
    let mut row = account("Work", 51.0);
    row.captured_at = Some(NOW - 901.0);
    let feed = panel(&[row], "Work", &[]);
    assert_eq!(feed.verdict, "canttell");
    assert!(feed.freshness.contains("over 15 min"), "{}", feed.freshness);
    assert!(feed.freshness.contains(':'));
}

#[test]
fn insufficient_samples_never_forecast() {
    let rows = [account("Work", 45.0)];
    for samples in [&history(&rows[0], 4.0)[1..], &history(&rows[0], 0.0)[..]] {
        let feed = panel(&rows, "Work", samples);
        assert_eq!(feed.sentence, "Work has 55% left");
        assert!(feed.forecast.is_none());
        assert!(feed.switch_target.is_none());
    }
}

#[test]
fn future_handoff_does_not_age_out_a_fresh_reserve() {
    let mut rows = [account("Work", 96.0), account("Reserve", 0.0)];
    rows[0].tier = Some("max 5x".into());
    rows[1].tier = Some("max 20x".into());
    let feed = panel(&rows, "Work", &history(&rows[0], 1.4));
    let forecast = feed.forecast.unwrap();
    assert_eq!(forecast.next_day, Some(7));
    assert!(feed.detail.contains("week"));
}

#[test]
fn forecast_stays_anchored_to_capture_and_expires_with_it() {
    let a = account("Work", 76.0);
    let samples = history(&a, 8.0);
    let rows = [a];
    let first = panel(&rows, "Work", &samples);
    let next = build_feed(&rows, "Work", &samples, vec![], NOW + 480.0);
    assert_eq!(first.sentence, next.sentence);
    let expired = build_feed(&rows, "Work", &samples, vec![], NOW + FRESHNESS_TTL);
    assert!(expired.forecast.is_none());
    assert!(expired.lanes[0].room_pct.is_none());
}

#[test]
fn a_short_window_alone_cannot_promise_a_week() {
    let mut a = account("Work", 47.0);
    a.five_hour_pct = Some(33.0);
    a.five_hour_resets_at = Some(NOW + 7200.0);
    let mut samples = history(&a, 0.0);
    for (i, s) in samples.iter_mut().enumerate() {
        s.five_hour = Some([31.0, 33.0][i]);
        s.five_hour_resets_at = a.five_hour_resets_at;
    }
    assert!(panel(&[a], "Work", &samples).forecast.is_none());
}

#[test]
fn retrust_one_follows_the_selected_account_across_a_reorder() {
    let mut rows = [account("Desk", 0.0), account("Studio", 0.0)];
    for row in &mut rows {
        row.email = format!("{}@example.invalid", row.nickname);
        row.last_error = Some("needs login: unreadable (-1)".into());
    }
    let retries = [(rows[1].email.clone(), Retry::Restored)];
    let mut feed = panel(&rows, &rows[0].email, &[]);
    feed.apply_retries(&retries);
    assert!(feed.detail.contains("Re-trust"));
    assert_eq!(feed.sign_ins[0].retry, None);
    assert_eq!(feed.sign_ins[1].retry, Some(Retry::Restored));
    let mut feed = panel(&rows, &rows[1].email, &[]);
    feed.apply_retries(&retries);
    assert_eq!(feed.sign_ins[0].nick, "Studio");
    assert_eq!(feed.sentence, "Access restored");
    assert_eq!(feed.sign_ins[1].retry, None);
    let json = serde_json::to_string(&feed).unwrap();
    assert!(!json.contains("example.invalid"));
    assert!(json.contains(r#""retry":"restored""#));
    let mut feed = panel(&rows, "", &[]);
    feed.apply_retries(&retries);
    assert!(feed.detail.contains("Re-trust"));
    feed.apply_retries(&[(rows[0].email.clone(), Retry::Restored), (rows[1].email.clone(), Retry::Restored)]);
    assert_eq!(feed.sentence, "Access restored");
}

#[test]
fn sign_in_commands_follow_their_rows_without_leaking_addresses() {
    let mut rows = [
        account("Work", 100.0),
        account("Side", 0.0),
        account("Mint", 0.0),
        account("Lost", 0.0),
    ];
    for a in &mut rows {
        a.email = [a.nickname.as_str(), "example.invalid"].join("@");
    }
    rows[2].last_error = Some("needs login".into());
    rows[3].last_error = Some("needs login: unreadable (-1)".into());
    let feed = panel(&rows, &rows[0].email, &[]);
    let json = serde_json::to_string(&feed).unwrap();
    assert!(!json.contains("example.invalid") && !json.contains("auth login"));
    assert_eq!(feed.actions.len(), 3);
    assert_eq!(
        feed.actions[0],
        Some(RowAction::CopyLogin(format!("claude auth login --email {}", rows[1].email)))
    );
    assert_eq!(feed.actions[1], Some(RowAction::Retrust(rows[3].email.clone())));
    assert_eq!(
        feed.actions[2],
        Some(RowAction::CopyLogin(format!("claude auth login --email {}", rows[2].email)))
    );
}

#[test]
fn next_short_window_can_run_out_before_the_weekly_reset() {
    let mut a = account("Work", 47.0);
    a.five_hour_pct = Some(40.0);
    a.five_hour_resets_at = Some(NOW + 3600.0);
    let mut samples = history(&a, 0.25);
    for (i, s) in samples.iter_mut().enumerate() {
        s.five_hour = Some([10.0, 40.0][i]);
        s.five_hour_resets_at = a.five_hour_resets_at;
    }
    let feed = panel(&[a], "Work", &samples);
    assert_eq!(
        feed.sentence,
        format!("Work runs out around {}", when(NOW + 15600.0, NOW))
    );
    assert!(!feed.forecast.unwrap().reaches_reset);
}

#[test]
fn missing_week_cannot_be_full_from_a_short_reading() {
    let mut a = account("Work", 0.0);
    a.five_hour_pct = Some(0.0);
    a.weekly_pct = None;
    let feed = panel(&[a], "Work", &[]);
    assert!(feed.sentence.contains("week"));
    assert_eq!(feed.lanes[0].amount, "Unknown");
    assert!(feed.forecast.is_none());
}

#[test]
fn a_partial_reserve_is_named_only_if_it_has_more_room() {
    let rows = [account("Work", 76.0), account("Side", 34.0)];
    let feed = panel(&rows, "Work", &history(&rows[0], 8.0));
    assert_eq!(feed.switch_target.as_deref(), Some("Side"));
    assert_eq!(feed.detail, "Side has 66% left.");
}

#[test]
fn another_tool_cannot_refresh_an_old_claude_reading() {
    let mut a = account("Desk", 46.0);
    a.captured_at = Some(NOW - 3400.0);
    let mut other = account("Tool", 18.0);
    other.provider = Some(Provider::Codex);
    let feed = panel(&[a, other], "", &[]);
    assert!(feed.freshness.contains("over 15 min"));
}

#[test]
fn an_incomplete_rate_span_is_not_a_forecast() {
    let a = account("Desk", 61.0);
    let mut samples = history(&a, 4.5);
    samples[0].weekly_resets_at = None;
    assert!(panel(&[a], "Desk", &samples).forecast.is_none());
}

#[test]
fn exhausted_short_allowance_shows_its_own_reset() {
    let mut row = account("Studio", 15.0);
    row.five_hour_pct = Some(100.0);
    row.five_hour_resets_at = Some(NOW + 1200.0);
    let feed = panel(&[row.clone()], "Studio", &[]);
    let lane = &feed.lanes[0];
    assert_eq!(lane.amount, "0% left");
    assert_eq!(lane.clock.as_deref(), Some(clock(NOW + 1200.0).as_str()));
    assert_eq!(lane.reset_day, Some(day_index(NOW + 1200.0, NOW)));
    assert!(lane.reset.contains("5-hour"));
    assert_eq!(
        serde_json::to_value(&feed).unwrap()["resetKey"],
        "Limit resets"
    );
    assert!(feed.sentence.contains("5-hour"));
    row.five_hour_resets_at = None;
    assert_eq!(
        panel(&[row.clone()], "Studio", &[]).lanes[0].reset,
        "Reset unknown"
    );
    row.weekly_pct = Some(100.0);
    assert_eq!(panel(&[row], "Studio", &[]).lanes[0].reset_day, Some(3));
}

#[test]
fn a_weekly_rate_cannot_clear_a_missing_short_window() {
    let row = account("Home", 16.0);
    let feed = panel(std::slice::from_ref(&row), "Home", &history(&row, 0.1));
    assert_eq!(feed.sentence, "Home has 84% left");
    assert!(feed.detail.contains("5-hour usage unknown"));
    assert!(feed.forecast.is_none());
    assert!(feed.switch_target.is_none());
}

#[test]
fn stale_alternatives_are_not_known_to_be_worse() {
    let mut other = account("Spare", 4.0);
    other.captured_at = Some(NOW - 1800.0);
    for used in [84.0, 100.0] {
        let active = account("Desk", used);
        let samples = history(&active, 8.0);
        let feed = panel(&[active.clone(), other.clone()], "Desk", &samples);
        assert_eq!(feed.detail, "No other account has a current reading.");
        assert!(feed.switch_target.is_none());
        let feed = panel(
            &[active, other.clone(), account("Studio", 100.0)],
            "Desk",
            &samples,
        );
        assert_eq!(feed.detail, "No better account is ready.");
    }
}
