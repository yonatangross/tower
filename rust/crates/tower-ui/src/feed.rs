//! The panel reads one immutable snapshot. Numbers and times are derived here;
//! the page only lays out calendar cells and forwards explicit user actions.
use serde::Serialize;
use time::{Date, OffsetDateTime, UtcOffset};
use tower_core::pace::PaceSample;
use tower_core::snapshot::{apple_to_unix, AccountSnapshot, AppleTime, CAPPED_PCT, FRESHNESS_TTL};
use tower_core::Provider;

use crate::dash::short_duration;
mod plan;
use plan::Forecast;

const WEEK_SECONDS: f64 = 7.0 * 86400.0;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FeedLane {
    pub nick: String,
    pub in_use: bool,
    pub room_pct: Option<f64>,
    pub amount: String,
    pub reset_day: Option<usize>,
    pub clock: Option<String>,
    pub reset: String,
    pub stale: bool,
    pub reading: String,
    pub blocked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retry: Option<Retry>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Retry {
    Checking,
    Restored,
    Failed,
}

/// Native only. The page receives a row number and revision, never the
/// account identifier or a command it could substitute for a row action.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RowAction {
    CopyLogin(String),
    Retrust(String),
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FeedCredit {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    pub as_of: String,
    pub cap: f64,
}

#[derive(Serialize, Debug)]
pub struct FeedProvider {
    pub key: &'static str,
    pub name: &'static str,
    pub amount: String,
    pub note: String,
    pub connect: bool,
    pub manual: bool,
}

#[derive(Serialize, Debug)]
pub struct FeedDay {
    label: &'static str,
    date: u8,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Feed {
    pub verdict: &'static str,
    pub sentence: String,
    pub detail: String,
    pub switch_target: Option<String>,
    pub forecast: Option<Forecast>,
    pub reset_key: &'static str,
    pub lanes: Vec<FeedLane>,
    pub sign_ins: Vec<FeedLane>,
    pub credits: Vec<FeedCredit>,
    pub providers: Vec<FeedProvider>,
    pub freshness: String,
    pub month: String,
    pub days: Vec<FeedDay>,
    pub notes: Vec<String>,
    pub free_resets: tower_store::resets::Report,
    // Slot zero belongs to the main action. Sign-in rows follow in display order.
    #[serde(skip)]
    pub(crate) actions: Vec<Option<RowAction>>,
}

impl Feed {
    // Render a result by native identifier even if another refresh reordered
    // the rows. A grant says nothing about remaining usage.
    pub(crate) fn apply_retries(&mut self, retries: &[(String, Retry)]) {
        for (row, action) in self.sign_ins.iter_mut().zip(self.actions.iter().skip(1)) {
            if let Some(RowAction::Retrust(account)) = action {
                row.retry = retries.iter().find(|(id, _)| id == account).map(|(_, status)| *status);
            }
        }
        let active = self.lanes.iter().chain(&self.sign_ins).find(|row| row.in_use);
        let restored = |row: &FeedLane| row.retry == Some(Retry::Restored);
        let mut blocked = self.sign_ins.iter().filter(|row| row.blocked).peekable();
        if active.is_some_and(restored) || (active.is_none() && blocked.peek().is_some() && blocked.all(restored)) {
            self.sentence = "Access restored".into();
            self.detail = "Usage will update at the next check.".into();
        }
    }
}

fn local(t: AppleTime) -> OffsetDateTime {
    let utc = OffsetDateTime::from_unix_timestamp(apple_to_unix(t) as i64)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    utc.to_offset(UtcOffset::local_offset_at(utc).unwrap_or(UtcOffset::UTC))
}

fn weekday(d: Date) -> &'static str {
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
        [d.weekday().number_days_from_sunday() as usize]
}

fn clock(t: AppleTime) -> String {
    let d = local(t);
    format!("{:02}:{:02}", d.hour(), d.minute())
}

fn when(t: AppleTime, now: AppleTime) -> String {
    let d = local(t).date();
    if d == local(now).date() {
        clock(t)
    } else {
        format!("{} {}", weekday(d), clock(t))
    }
}

// Calendar columns, not fixed 24h bins. This also works across a DST change.
fn day_index(t: AppleTime, now: AppleTime) -> usize {
    (local(t).date() - local(now).date()).whole_days().max(0) as usize
}

fn reading(captured: Option<AppleTime>, now: AppleTime) -> String {
    let Some(t) = captured.filter(|t| *t <= now) else {
        return "No reading yet".into();
    };
    let time = if now - t >= WEEK_SECONDS {
        let d = local(t);
        format!("{}/{} {}", d.day(), u8::from(d.month()), clock(t))
    } else {
        when(t, now)
    };
    if now - t > FRESHNESS_TTL {
        format!("{time} · over 15 min ago")
    } else {
        format!("Checked at {time}")
    }
}

fn used_now(a: &AccountSnapshot, now: AppleTime) -> Option<f64> {
    // The store normalizes an expired window to zero. Only a subsequent
    // capture can tell us that the account really is full.
    if a.needs_login() {
        return None;
    }
    let fresh = |pct: Option<f64>, reset: Option<f64>, derived: Option<bool>| {
        pct.filter(|p| {
            (0.0..=100.0).contains(p)
                && derived != Some(true)
                && reset.is_none_or(|r| r > now)
                && a.captured_at
                    .is_some_and(|t| (0.0..=FRESHNESS_TTL).contains(&(now - t)))
        })
    };
    let week = fresh(a.weekly_pct, a.weekly_resets_at, a.weekly_reset);
    let short = fresh(a.five_hour_pct, a.five_hour_resets_at, a.five_hour_reset);
    if a.kind() == Provider::Claude && week.is_none() {
        return None;
    }
    week.into_iter().chain(short).reduce(f64::max)
}

fn percent(pct: f64) -> String {
    if pct > 0.0 && pct < 1.0 {
        "<1%".into()
    } else if pct > 99.0 && pct < 100.0 {
        ">99%".into()
    } else {
        format!("{pct:.0}%")
    }
}

fn short_limit_only(a: &AccountSnapshot, used: Option<f64>) -> bool {
    used == Some(100.0) && a.weekly_pct.is_some_and(|u| u < 100.0)
}

fn lane(a: &AccountSnapshot, active: bool, now: AppleTime) -> FeedLane {
    let used = used_now(a, now);
    let room = used.map(|used| 100.0 - used);
    let blocked = a.needs_retrust();
    let stale = !blocked && a.captured_at.is_some_and(|t| now - t > FRESHNESS_TTL);
    let amount = match room {
        Some(100.0) => "Full".into(),
        Some(n) => format!("{} left", percent(n)),
        None if blocked => "needs your click".into(),
        None if stale => "Stale".into(),
        None => "Unknown".into(),
    };
    // When the short limit alone stops work, the weekly refill is not
    // the time at which the displayed zero clears.
    let short_block = short_limit_only(a, used);
    let reset = if short_block {
        a.five_hour_resets_at
    } else {
        a.weekly_resets_at
    }
    .filter(|t| t.is_finite());
    let next = reset.filter(|t| *t > now && *t - now <= WEEK_SECONDS);
    let description = match reset {
        Some(t) if t <= now => format!("Reset {} at {}", weekday(local(t).date()), clock(t)),
        Some(t) if short_block => format!("5-hour limit resets {}", when(t, now)),
        Some(t) => format!("Resets {} at {}", weekday(local(t).date()), clock(t)),
        None => "Reset unknown".into(),
    };
    FeedLane {
        nick: a.nickname.clone(),
        in_use: active,
        room_pct: room,
        amount,
        reset_day: next.map(|t| day_index(t, now)),
        clock: next.map(clock),
        reset: if blocked { "needs your click".into() } else { description },
        stale,
        reading: reading(a.captured_at, now),
        blocked,
        retry: None,
    }
}

pub fn build_feed(
    accounts: &[AccountSnapshot],
    active_email: &str,
    samples: &[PaceSample],
    credits: Vec<FeedCredit>,
    now: AppleTime,
) -> Feed {
    let mut rows: Vec<_> = accounts
        .iter()
        .filter(|a| a.kind() == Provider::Claude)
        .collect();
    let active = rows
        .iter()
        .copied()
        .find(|a| !active_email.is_empty() && a.email.eq_ignore_ascii_case(active_email));
    let plan = plan::decide(&rows, active, samples, now);
    let is_active = |a: &AccountSnapshot| active.is_some_and(|v| v.email == a.email);
    let is_next = |a: &AccountSnapshot| plan.target.is_some_and(|v| v.email == a.email);
    let next_reset = |a: &AccountSnapshot| {
        a.weekly_resets_at
            .filter(|t| *t > now)
            .unwrap_or(f64::INFINITY)
    };
    rows.sort_by(|a, b| {
        is_active(b)
            .cmp(&is_active(a))
            .then_with(|| is_next(b).cmp(&is_next(a)))
            .then_with(|| next_reset(a).total_cmp(&next_reset(b)))
            .then_with(|| a.id().cmp(&b.id()))
    });
    let reset_key = if rows
        .iter()
        .any(|row| short_limit_only(row, used_now(row, now)))
    {
        "Limit resets"
    } else {
        "Full again"
    };
    let mut lanes = Vec::new();
    let mut sign_ins = Vec::new();
    let login = |a: &AccountSnapshot| RowAction::CopyLogin(crate::login_command::command(&a.email));
    let mut actions = vec![plan.target.map(login)];
    for row in rows {
        let dest = if row.needs_login() {
            actions.push(Some(if row.needs_retrust() {
                RowAction::Retrust(row.email.clone())
            } else {
                login(row)
            }));
            &mut sign_ins
        } else {
            &mut lanes
        };
        dest.push(lane(row, is_active(row), now));
    }
    let today = local(now).date();
    let days = (0..=7)
        .map(|i| {
            let d = today + time::Duration::days(i);
            FeedDay {
                label: if i == 0 { "Now" } else { weekday(d) },
                date: d.day(),
            }
        })
        .collect();
    let captured = match active {
        Some(a) => a.captured_at,
        None => accounts
            .iter()
            .filter(|a| a.kind() == Provider::Claude)
            .filter_map(|a| a.captured_at)
            .filter(|t| *t <= now)
            .reduce(f64::max),
    };
    Feed {
        verdict: plan.verdict,
        sentence: plan.sentence,
        detail: plan.detail,
        switch_target: plan.target.map(|a| a.nickname.clone()),
        forecast: plan.forecast,
        reset_key,
        lanes,
        sign_ins,
        freshness: reading(captured, now),
        days,
        month: today.month().to_string()[..3].to_string(),
        providers: providers(accounts, now),
        credits,
        notes: vec![],
        free_resets: Default::default(),
        actions,
    }
}

fn providers(accounts: &[AccountSnapshot], now: AppleTime) -> Vec<FeedProvider> {
    use Provider::*;
    [Codex, Agy, Devin, Cursor, Openrouter, Muse, Pi, Typesafe]
        .into_iter()
        .filter_map(|kind| {
            let rows: Vec<_> = accounts.iter().filter(|a| a.kind() == kind).collect();
            if rows.is_empty() && kind != Cursor {
                return None;
            }
            let last = rows.iter().filter_map(|a| a.captured_at).reduce(f64::max);
            let problem = rows
                .iter()
                .filter_map(|a| a.last_error.as_deref())
                .find(|e| kind == Cursor && tower_providers::cursor::needs_connect(Some(e)));
            let stale = last.is_some_and(|t| now - t > FRESHNESS_TTL);
            let room = rows
                .iter()
                .filter_map(|a| used_now(a, now))
                .reduce(f64::min);
            let connect = kind == Cursor && (problem.is_some() || room.is_none());
            let amount = match kind {
                _ if problem.is_some() => "Reconnect".into(),
                _ if stale => "Stale".into(),
                Cursor if last.is_none() => "Not linked".into(),
                Openrouter | Typesafe => rows
                    .iter()
                    .filter(|a| {
                        a.captured_at
                            .is_some_and(|t| (0.0..=FRESHNESS_TTL).contains(&(now - t)))
                    })
                    .filter_map(|a| a.balance_usd)
                    .reduce(f64::max)
                    .map_or_else(|| "No reading".into(), |usd| format!("${usd:.2}")),
                _ => room.map_or_else(
                    || "No reading".into(),
                    |u| format!("{} left", percent(100.0 - u)),
                ),
            };
            let manual = kind == Agy || rows.iter().any(|a| a.source.as_deref() == Some("manual"));
            let mut note = problem
                .map(str::to_owned)
                .unwrap_or_else(|| reading(last, now));
            if manual {
                note.push_str(" · entered by hand");
            }
            Some(FeedProvider {
                key: kind.as_str(),
                name: kind.label(),
                amount,
                note,
                connect,
                manual,
            })
        })
        .collect()
}

#[cfg(test)]
mod cases;
#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn seat(
        email: &str,
        nick: &str,
        weekly_pct: Option<f64>,
        resets_in: f64,
        now: AppleTime,
    ) -> AccountSnapshot {
        AccountSnapshot {
            email: email.to_string(),
            nickname: nick.to_string(),
            plan: "max".to_string(),
            tier: None,
            five_hour_pct: weekly_pct,
            five_hour_resets_at: Some(now + 3600.0),
            weekly_pct,
            weekly_resets_at: Some(now + resets_in),
            five_hour_reset: None,
            weekly_reset: None,
            scoped: vec![],
            captured_at: Some(now - 60.0),
            last_error: None,
            notified: Default::default(),
            provider: Some(Provider::Claude),
            credit_balance: None,
            balance_usd: None,
            available_pct: None,
            crossing: None,
            model: None,
            source: None,
            read_at: Some(now - 60.0),
            free_resets: None,
        }
    }

    #[test]
    fn lanes_sorted_by_reset_after_active() {
        let now = 1_000_000.0;
        let rows = [
            seat("a", "side", Some(0.0), -7200.0, now),
            seat("b", "team", Some(35.0), 86400.0, now),
            seat("c", "home", Some(97.0), 86400.0 * 3.0, now),
        ];
        let feed = build_feed(&rows, "b", &[], vec![], now);
        assert_eq!(
            feed.lanes
                .iter()
                .map(|a| a.nick.as_str())
                .collect::<Vec<_>>(),
            ["team", "home", "side"]
        );
        assert_eq!(feed.lanes[0].amount, "65% left");
        assert_eq!(feed.lanes[1].amount, "3% left");
        assert_eq!(feed.lanes[2].amount, "Unknown");
        assert!(feed.lanes[2].reset.starts_with("Reset "));
        assert_eq!(feed.lanes[2].reset_day, None);
    }

    #[test]
    fn unknown_never_zero_in_json() {
        let now = 1_000_000.0;
        let mut blind = seat("a", "work", None, 86400.0, now);
        blind.captured_at = None;
        let feed = build_feed(&[blind], "a", &[], vec![], now);
        let json = serde_json::to_value(feed).unwrap();
        assert!(json["lanes"][0]["roomPct"].is_null());
        assert_eq!(json["lanes"][0]["amount"], "Unknown");
        assert!(json["forecast"].is_null());
    }

    #[test]
    fn a_cursor_sign_in_that_did_not_save_shows_in_the_panel() {
        let now = 1_000_000.0;
        let mut row = seat("cursor", "cursor", Some(23.0), 86400.0, now);
        row.provider = Some(Provider::Cursor);
        row.last_error = Some(
            "Cursor's new sign-in did not save (<-25293>). Connect Cursor in Tower again.".into(),
        );
        let feed = build_feed(&[row.clone()], "", &[], vec![], now);
        let p = &feed.providers[0];
        assert!(p.connect);
        assert!(p.note.contains("did not save"));
        assert_eq!(p.amount, "Reconnect");
        row.last_error = Some("network down".into());
        assert!(!build_feed(&[row], "", &[], vec![], now).providers[0].connect);
    }

    #[test]
    fn disconnected_cursor_stays_in_the_tool_row() {
        let now = 1_000_000.0;
        let mut row = seat("cursor", "cursor", Some(0.0), -86400.0, now);
        row.provider = Some(Provider::Cursor);
        row.captured_at = Some(now - 60.0 * 86400.0);
        let feed = build_feed(&[row], "", &[], vec![], now);
        assert!(feed.providers[0].connect);
        assert_eq!(feed.providers[0].amount, "Stale");
        assert!(feed.providers[0].note.contains("over 15 min"));
        let empty = build_feed(&[], "", &[], vec![], now);
        assert_eq!(empty.providers[0].amount, "Not linked");
        assert!(empty.providers[0].connect);
    }

    #[test]
    fn a_stale_active_seat_draws_no_forecast() {
        let now = 1_000_000.0;
        let mut row = seat("work", "work", Some(35.0), 86400.0, now);
        row.captured_at = Some(now - 1320.0);
        let feed = build_feed(&[row], "work", &[], vec![], now);
        assert_eq!(feed.verdict, "canttell");
        assert!(feed.sentence.contains("work was read 22m ago"));
        assert!(feed.lanes[0].room_pct.is_none());
        assert!(feed.forecast.is_none());
    }

    #[test]
    fn a_live_week_without_a_short_window_still_gives_the_reading() {
        let now = 1_000_000.0;
        let mut row = seat("work", "work", Some(32.0), 86400.0, now);
        row.five_hour_pct = None;
        row.five_hour_resets_at = None;
        let feed = build_feed(&[row], "work", &[], vec![], now);
        assert_eq!(feed.lanes[0].room_pct, Some(68.0));
        assert!(feed.detail.contains("Weekly reading only"));
        assert!(feed.forecast.is_none());
    }

    #[test]
    fn a_blocked_key_asks_for_retrust_and_a_missing_login_for_sign_in() {
        let now = 1_000_000.0;
        let mut row = seat("work", "work", Some(35.0), 86400.0, now);
        row.captured_at = Some(now - 3600.0);
        row.last_error = Some("needs login: Keychain item unreadable (-25293)".into());
        let feed = build_feed(&[row.clone()], "work", &[], vec![], now);
        assert!(feed.detail.contains("Re-trust"));
        assert!(feed.sign_ins[0].blocked);
        assert_eq!(feed.sign_ins[0].amount, "needs your click");
        assert_eq!(feed.sign_ins[0].reset, "needs your click");
        assert!(!feed.sign_ins[0].stale);
        row.last_error = Some(tower_core::snapshot::NEEDS_LOGIN_TEXT.into());
        let feed = build_feed(&[row], "work", &[], vec![], now);
        assert!(feed.sentence.contains("Sign in"));
        assert!(!feed.sign_ins[0].blocked);
        assert!(feed.lanes.is_empty());
    }

    #[test]
    fn calendar_cells_match_local_reset_dates_even_near_midnight() {
        let today = local(850_000_000.0);
        let now = today
            .date()
            .with_hms(23, 59, 0)
            .unwrap()
            .assume_offset(today.offset())
            .unix_timestamp() as f64
            - tower_core::APPLE_EPOCH_OFFSET;
        let rows = [
            seat("a", "home", Some(31.0), 120.0, now),
            seat("b", "desk", Some(15.0), WEEK_SECONDS, now),
        ];
        let feed = build_feed(&rows, "a", &[], vec![], now);
        assert_eq!(feed.days.len(), 8);
        assert_eq!(feed.days[0].label, "Now");
        for (lane, index) in feed.lanes.iter().zip([1, 7]) {
            assert_eq!(lane.reset_day, Some(index));
            assert!(lane.reset.contains(feed.days[index].label));
        }
    }
}
