//! The feed builder: machine state in, the exact JSON panel.html consumes
//! out. Pure and testable; the shape is pinned by the approved design and
//! the page's rendering code, not by invention. Every money/percent unknown
//! is null, never zero.

use serde::Serialize;
use tower_core::advice::Advice;
use tower_core::pace::{self, Burn, PaceSample};
use tower_core::snapshot::{AccountSnapshot, AppleTime, Trust, CAPPED_PCT};
use tower_core::Provider;

use crate::dash::{burn_multiple, short_duration};

pub const WEEK_SECONDS: f64 = 7.0 * 86400.0;

#[derive(Serialize, Debug, Clone)]
pub struct FeedActive {
    pub nick: String,
    pub plan: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(rename = "roomPct", skip_serializing_if = "Option::is_none")]
    pub room_pct: Option<f64>,
    #[serde(rename = "resetLine")]
    pub reset_line: String,
    #[serde(rename = "fiveFrac", skip_serializing_if = "Option::is_none")]
    pub five_frac: Option<f64>,
    #[serde(rename = "fiveEven")]
    pub five_even: f64,
    #[serde(rename = "fiveNote")]
    pub five_note: String,
    #[serde(rename = "weekFrac", skip_serializing_if = "Option::is_none")]
    pub week_frac: Option<f64>,
    #[serde(rename = "weekEven")]
    pub week_even: f64,
    #[serde(rename = "weekNote")]
    pub week_note: String,
}

#[derive(Serialize, Debug, Clone)]
pub struct FeedLane {
    pub nick: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(rename = "resetFrac", skip_serializing_if = "Option::is_none")]
    pub reset_frac: Option<f64>,
    pub label: String,
    #[serde(default)]
    pub capped: bool,
    #[serde(rename = "inUse", default)]
    pub in_use: bool,
}

#[derive(Serialize, Debug, Clone)]
pub struct FeedAction {
    pub verb: String,
    pub label: String,
}

#[derive(Serialize, Debug, Clone)]
pub struct FeedAttention {
    pub kind: String,
    pub text: String,
    pub dim: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<FeedAction>,
}

#[derive(Serialize, Debug, Clone)]
pub struct FeedCredit {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    #[serde(rename = "asOf")]
    pub as_of: String,
    pub cap: f64,
}

#[derive(Serialize, Debug, Clone)]
pub struct FeedProvider {
    pub key: String,
    pub name: String,
    pub line: String,
    pub how: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<FeedAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spark: Option<Vec<f64>>,
}

/// One day label on the week chart: its weekday and where it sits on the
/// same now-to-a-week-out scale as the lane dots.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct FeedDay {
    pub label: String,
    pub frac: f64,
}

/// The share of the track one day label needs: about 34 px of its 560.
const DAY_LABEL_ROOM: f64 = 0.06;

/// The day labels the chart draws: today at the left edge, then each local
/// midnight inside the coming week, placed on the dots' own scale
/// ((t - now) / week). Evenly spaced labels put "Tue" a full day after now
/// whatever the hour, so late on Monday a Tuesday refill drew under "Mon".
/// Today's label gives way when tomorrow's tick is too close to fit both.
pub fn day_marks(now: AppleTime, offset: time::UtcOffset) -> Vec<FeedDay> {
    let unix = tower_core::snapshot::apple_to_unix(now);
    let Ok(start) = time::OffsetDateTime::from_unix_timestamp(unix as i64) else { return Vec::new() };
    let start = start.to_offset(offset);
    let name = |d: time::Date| ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][d.weekday().number_days_from_sunday() as usize].to_string();
    let mut out = vec![FeedDay { label: name(start.date()), frac: 0.0 }];
    for i in 1..=7 {
        let day = start.date() + time::Duration::days(i);
        let midnight = day.midnight().assume_offset(offset).unix_timestamp() as f64;
        let frac = (midnight - unix) / WEEK_SECONDS;
        // A label past 95% has no room left of the edge to print in.
        if frac > 0.0 && frac < 0.95 {
            out.push(FeedDay { label: name(day), frac });
        }
    }
    if out.get(1).is_some_and(|d| d.frac < DAY_LABEL_ROOM) {
        out.remove(0);
    }
    out
}

fn calendar_day(t: AppleTime) -> String {
    let unix = tower_core::snapshot::apple_to_unix(t);
    match time::OffsetDateTime::from_unix_timestamp(unix as i64) {
        Ok(dt) => {
            let d = dt.to_offset(time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC)).date();
            format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
        }
        Err(_) => "?".to_string(),
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct Feed {
    pub verdict: String,
    pub sentence: String,
    #[serde(rename = "switchTarget", skip_serializing_if = "Option::is_none")]
    pub switch_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<FeedActive>,
    pub lanes: Vec<FeedLane>,
    pub attention: Vec<FeedAttention>,
    pub credits: Vec<FeedCredit>,
    pub providers: Vec<FeedProvider>,
    pub freshness: String,
    pub days: Vec<FeedDay>,
}

fn room_of(a: &AccountSnapshot, now: AppleTime) -> Option<f64> {
    a.trusted_used_pct(now).map(|u| (100.0 - u).max(0.0))
}

/// Window progress: how far through its reset cycle the window is, 0..1.
/// The week lane position and the even-pace tick both derive from this.
fn window_progress(resets_at: Option<AppleTime>, window_len: f64, now: AppleTime) -> Option<f64> {
    let r = resets_at?;
    let remaining = r - now;
    if remaining < 0.0 || remaining > window_len {
        return None;
    }
    Some(1.0 - remaining / window_len)
}

fn weekday_clock(t: AppleTime) -> String {
    // apple time -> unix -> civil weekday without a tz database: the store
    // carries unix-compatible epochs, and for the lane labels local time is
    // what the operator reads. time crate handles the local offset.
    let unix = tower_core::snapshot::apple_to_unix(t);
    match time::OffsetDateTime::from_unix_timestamp(unix as i64) {
        Ok(dt) => {
            let local = dt.to_offset(time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC));
            let wd = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][local.weekday().number_days_from_sunday() as usize];
            format!("{} {:02}:{:02}", wd, local.hour(), local.minute())
        }
        Err(_) => "?".to_string(),
    }
}

fn day_words(seconds: f64) -> String {
    if seconds >= 86400.0 {
        let d = seconds / 86400.0;
        if d < 1.5 { "1 day".to_string() } else { format!("{:.0} days", d) }
    } else {
        format!("{:.0}h", seconds / 3600.0)
    }
}

/// The hero sentence in time-words: how long the fine state lasts and what
/// happens next. The unit the operator thinks in, never a percentage.
pub fn hero_sentence(
    verdict: &str,
    active: Option<&AccountSnapshot>,
    runout: Option<f64>,
    now: AppleTime,
) -> String {
    match (verdict, active) {
        ("yes", Some(a)) => {
            let refill = a.weekly_resets_at.filter(|t| *t > now).map(|t| {
                format!("then {} refills {}", a.nickname, weekday_clock(t).split(' ').next().unwrap_or("?"))
            });
            match runout {
                Some(s) if s < 3.0 * 86400.0 => {
                    format!("fine for {} · {}", day_words(s), refill.unwrap_or_default())
                }
                _ => {
                    let left = a.weekly_resets_at.map(|t| (t - now).max(0.0)).unwrap_or(0.0);
                    format!(
                        "fine for {} · {}",
                        day_words(left.max(86400.0)),
                        refill.unwrap_or_else(|| format!("{} has the week ahead of it", a.nickname))
                    )
                }
            }
        }
        ("switch", Some(a)) => match runout {
            Some(s) => format!("{} runs out in ~{}", a.nickname, short_duration(s)),
            None => format!("{} is past the switch line", a.nickname),
        },
        (_, Some(a)) => {
            // A key macOS will not open is mended by re-trust; only a seat the
            // provider refused, or one with no key left, needs a login.
            let blocked = a.last_error.as_deref().is_some_and(|e| e.contains("unreadable ("));
            let why = match (a.needs_login(), blocked) {
                (true, true) => " (macOS blocks its key: press re-trust)",
                (true, false) => " (log in again)",
                _ => "",
            };
            match a.captured_at {
                Some(t) => format!(
                    "{} has no live reading{} · last one {} ago",
                    a.nickname,
                    why,
                    short_duration((now - t).max(0.0))
                ),
                None => format!("{} has never been read{}", a.nickname, why),
            }
        }
        _ => "no Claude seat to read".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_feed(
    accounts: &[AccountSnapshot],
    active_email: &str,
    samples: &[PaceSample],
    advice: Option<&Advice>,
    cursor_connected: bool,
    credits: Vec<FeedCredit>,
    now: AppleTime,
) -> Feed {
    let claude: Vec<&AccountSnapshot> = accounts.iter().filter(|a| a.kind() == Provider::Claude).collect();
    let active = accounts
        .iter()
        .find(|a| a.email == active_email && a.kind() == Provider::Claude)
        .or_else(|| claude.first().copied());

    let burn: Option<Burn> = active.and_then(|a| pace::burn(samples, pace::size_of(a), now));
    let runout = active.and_then(|a| burn.as_ref().and_then(|b| pace::lasts_for(a, b, now)));

    let verdict = match advice {
        Some(Advice::SwitchTo { .. }) => "switch",
        Some(Advice::Stay { .. }) => "yes",
        _ => {
            if active.and_then(|a| a.trusted_used_pct(now)).is_some() { "yes" } else { "canttell" }
        }
    };

    let switch_target = match advice {
        Some(Advice::SwitchTo { nick, .. }) => Some(nick.clone()),
        _ => None,
    };

    let active_card = active.map(|a| {
        let week_progress = window_progress(a.weekly_resets_at, WEEK_SECONDS, now).unwrap_or(0.0);
        let five_progress = window_progress(a.five_hour_resets_at, 5.0 * 3600.0, now).unwrap_or(0.0);
        // A bar is drawn only from a live reading, the same rule the big
        // number follows: with "?" on the card there is nothing to draw.
        let live = |trust: Trust| !a.needs_login() && trust == Trust::Live;
        let five_frac = live(a.trust_five_hour(now)).then(|| a.effective_five_hour(now).0).flatten().map(|u| u / 100.0);
        let week_frac = live(a.trust_weekly(now)).then(|| a.effective_weekly(now).0).flatten().map(|u| u / 100.0);
        let multiple = burn_multiple(burn.as_ref());
        let five_note = match (five_frac, multiple) {
            (None, _) if a.five_hour_unreported(now) => "5h not reported".to_string(),
            (None, _) => "no live reading".to_string(),
            (_, Some(m)) if m >= 1.15 => format!("burning {:.1}x even", m),
            (_, Some(_)) => "even pace, calm".to_string(),
            (_, None) => "pace unknown".to_string(),
        };
        // The old fallback printed half the time to the reset as "headroom",
        // a figure no reading backs. Without a pace the note says so.
        let week_note = match (week_frac, runout) {
            (None, _) => "no live reading".to_string(),
            (_, Some(s)) if s < WEEK_SECONDS => format!("runs out in ~{}", short_duration(s)),
            (_, Some(_)) => "lasts to the reset".to_string(),
            (_, None) => "pace unknown".to_string(),
        };
        let reset_line = match (room_of(a, now), a.weekly_resets_at) {
            (_, Some(t)) => format!(
                "left of the week · resets {} · in {}",
                weekday_clock(t),
                day_words((t - now).max(0.0))
            ),
            (Some(_), None) => "left of the week · reset unknown".to_string(),
            _ => "week unknown".to_string(),
        };
        FeedActive {
            nick: a.nickname.clone(),
            plan: a.plan.clone(),
            model: a.model.clone(),
            room_pct: room_of(a, now),
            reset_line,
            five_frac,
            five_even: five_progress,
            five_note,
            week_frac,
            week_even: week_progress,
            week_note,
        }
    });

    let mut lanes: Vec<FeedLane> = claude
        .iter()
        .map(|a| {
            let frac = a.weekly_resets_at.and_then(|t| {
                if t > now { Some(((t - now) / WEEK_SECONDS).min(1.0)) } else { None }
            });
            let room = room_of(a, now);
            let capped = a.trusted_used_pct(now).map(|u| u >= CAPPED_PCT).unwrap_or(false);
            let label = match (a.weekly_resets_at, room) {
                // Past its reset the week has refilled; the next one is not
                // known until the seat is read again.
                (Some(t), _) if t <= now => format!("refilled {} · not read since", weekday_clock(t)),
                (Some(t), Some(r)) => format!("refill {} · {:.0}% left", weekday_clock(t), r),
                (Some(t), None) => format!("refill {}", weekday_clock(t)),
                _ => "reset unknown".to_string(),
            };
            FeedLane {
                nick: a.nickname.clone(),
                model: a.model.clone(),
                reset_frac: frac,
                label,
                capped,
                in_use: a.email == active_email,
            }
        })
        .collect();
    // By refill time; a seat with no place on the chart goes after the rest
    // (Option orders None first, which put a refilled seat at the top).
    lanes.sort_by(|x, y| match (x.reset_frac, y.reset_frac) {
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });

    // The attention strip: what needs the operator, actionable first.
    let mut attention: Vec<FeedAttention> = Vec::new();
    if !cursor_connected {
        // A Cursor row with a capture was connected once; only an absent row
        // (or one never read) is "never connected".
        let last_read = accounts
            .iter()
            .filter(|a| a.kind() == Provider::Cursor)
            .filter_map(|a| a.captured_at)
            .fold(None, |acc: Option<f64>, t| Some(acc.map_or(t, |x| x.max(t))));
        let text = match last_read {
            Some(t) => format!("<b>cursor</b> not read since {}", calendar_day(t)),
            None => "<b>cursor</b> never connected".to_string(),
        };
        attention.push(FeedAttention {
            kind: "act".to_string(),
            text,
            dim: "connect to read it live".to_string(),
            action: Some(connect_cursor()),
        });
    } else if let Some(why) = accounts.iter().find_map(cursor_problem) {
        attention.push(problem("cursor", why, Some(connect_cursor())));
    }
    for c in &credits {
        if c.as_of.contains("stale") {
            attention.push(FeedAttention {
                kind: "act".to_string(),
                text: format!("<b>{}</b> balance entry is stale", c.name),
                dim: c.as_of.clone(),
                action: Some(FeedAction { verb: format!("enter-{}", c.name), label: "update entry".to_string() }),
            });
        }
    }
    for a in accounts.iter().filter(|a| {
        a.kind() != Provider::Claude && a.trusted_used_pct(now).map(|u| u >= CAPPED_PCT).unwrap_or(false)
    }) {
        let back = a.weekly_resets_at.filter(|t| *t > now).map(|t| {
            format!("back {}, {}", weekday_clock(t), day_words(t - now))
        });
        attention.push(FeedAttention {
            kind: "bad".to_string(),
            text: format!("<b>{}</b> full{}", provider_key(a), back.map(|b| format!(" · {}", b)).unwrap_or_default()),
            dim: "nothing to do".to_string(),
            action: None,
        });
    }

    let providers = build_providers(accounts, cursor_connected, now);
    let freshness = active
        .and_then(|a| a.read_at.or(a.captured_at))
        .map(|t| format!("read {} ago", short_duration((now - t).max(0.0))))
        .unwrap_or_else(|| "never read".to_string());

    Feed {
        verdict: verdict.to_string(),
        sentence: hero_sentence(verdict, active, runout, now),
        switch_target,
        active: active_card,
        lanes,
        attention,
        credits,
        providers,
        freshness,
        days: day_marks(now, time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC)),
    }
}

/// Something only the person can mend, for the attention strip. `why` is shown as
/// text: the page would read it as markup.
pub fn problem(name: &str, why: &str, action: Option<FeedAction>) -> FeedAttention {
    FeedAttention {
        kind: "act".to_string(),
        text: format!("<b>{name}</b> needs you"),
        dim: as_text(why),
        action,
    }
}

fn as_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn connect_cursor() -> FeedAction {
    FeedAction { verb: "connect-cursor".to_string(), label: "connect".to_string() }
}

/// Why Cursor has to be connected again, also while an earlier reading still
/// makes it look connected.
fn cursor_problem(a: &AccountSnapshot) -> Option<&str> {
    let why = a.last_error.as_deref().filter(|_| a.kind() == Provider::Cursor);
    why.filter(|w| tower_providers::cursor::needs_connect(Some(w)))
}

fn provider_key(a: &AccountSnapshot) -> String {
    match a.kind() {
        Provider::Codex => "codex",
        Provider::Cursor => "cursor",
        Provider::Openrouter => "openrouter",
        Provider::Typesafe => "typesafe",
        Provider::Muse => "muse",
        Provider::Devin => "devin",
        Provider::Agy => "antigravity",
        _ => "other",
    }
    .to_string()
}

fn provider_display(key: &str) -> &'static str {
    match key {
        "codex" => "codex",
        "cursor" => "cursor",
        "openrouter" => "openrouter",
        "typesafe" => "typesafe",
        "muse" => "muse",
        "devin" => "devin",
        "antigravity" => "antigravity",
        _ => "other",
    }
}

fn build_providers(accounts: &[AccountSnapshot], cursor_connected: bool, now: AppleTime) -> Vec<FeedProvider> {
    let mut out: Vec<FeedProvider> = Vec::new();
    let mut grouped: std::collections::BTreeMap<String, Vec<&AccountSnapshot>> = std::collections::BTreeMap::new();
    for a in accounts.iter().filter(|a| a.kind() != Provider::Claude) {
        grouped.entry(provider_key(a)).or_default().push(a);
    }
    for (key, rows) in grouped {
        let count = rows.len();
        let full = rows.iter().filter(|a| a.trusted_used_pct(now).map(|u| u >= CAPPED_PCT).unwrap_or(false)).count();
        let best_room = rows.iter().filter_map(|a| room_of(a, now)).fold(None, |acc: Option<f64>, r| {
            Some(acc.map(|x| x.max(r)).unwrap_or(r))
        });
        let model = rows.iter().find_map(|a| a.model.clone());
        let trouble = rows.iter().find_map(|a| cursor_problem(a));
        let line = if let Some(why) = trouble {
            as_text(why)
        } else if full == count && count > 0 {
            let back = rows.iter().filter_map(|a| a.weekly_resets_at).filter(|t| *t > now).min_by(|x, y| {
                x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
            });
            format!(
                "{} seat{} · {} · <span class=\"hot\">full{}</span>",
                count,
                if count == 1 { "" } else { "s" },
                model.clone().unwrap_or_default(),
                back.map(|t| format!(", back {}", weekday_clock(t))).unwrap_or_default()
            )
        } else {
            match best_room {
                Some(r) => format!(
                    "{} seat{} · {} · {:.0}% left",
                    count,
                    if count == 1 { "" } else { "s" },
                    model.clone().unwrap_or_default(),
                    r
                ),
                None => format!("{} seat{} · no live reading", count, if count == 1 { "" } else { "s" }),
            }
        };
        let how = match key.as_str() {
            "codex" => "live read of the app-server",
            "cursor" => "cache only, no live read until connected",
            "antigravity" => "manual entry · at most this much room",
            "openrouter" => "money, not percent - self-imposed cap",
            "typesafe" => "vendor for the decision-model credits",
            _ => "",
        };
        let action = if key == "cursor" && (!cursor_connected || trouble.is_some()) {
            Some(connect_cursor())
        } else {
            None
        };
        out.push(FeedProvider {
            name: provider_display(&key).to_string(),
            key,
            line,
            how: how.to_string(),
            action,
            spark: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(email: &str, nick: &str, weekly_pct: Option<f64>, resets_in: f64, now: AppleTime) -> AccountSnapshot {
        let mut a = AccountSnapshot {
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
        };
        a.weekly_pct = weekly_pct;
        a
    }

    #[test]
    fn switch_verdict_carries_target() {
        let now = 1_000_000.0;
        let accounts = vec![
            seat("a@x", "y2g", Some(90.0), 86400.0, now),
            seat("b@x", "yai2g", Some(5.0), 400000.0, now),
        ];
        let advice = Advice::SwitchTo { nick: "yai2g".to_string(), pct: Some(95.0) };
        let feed = build_feed(&accounts, "a@x", &[], Some(&advice), true, vec![], now);
        assert_eq!(feed.verdict, "switch");
        assert_eq!(feed.switch_target.as_deref(), Some("yai2g"));
        let json = serde_json::to_string(&feed).unwrap();
        assert!(json.contains("\"switchTarget\":\"yai2g\""));
    }

    #[test]
    fn lanes_sorted_by_reset_and_capped_marked() {
        let now = 1_000_000.0;
        let accounts = vec![
            seat("a@x", "yaig", Some(97.0), 3.0 * 86400.0, now),
            seat("b@x", "y2g", Some(30.0), 86400.0, now),
        ];
        let feed = build_feed(&accounts, "", &[], None, true, vec![], now);
        assert_eq!(feed.lanes.len(), 2);
        assert_eq!(feed.lanes[0].nick, "y2g", "sooner reset first");
        assert!(feed.lanes[1].capped);
        assert!(!feed.lanes[0].capped);
        assert!(feed.lanes[0].label.contains("32% left") || feed.lanes[0].label.contains("70% left")
            || feed.lanes[0].label.contains("% left"), "label was {}", feed.lanes[0].label);
    }

    #[test]
    fn unknown_never_zero_in_json() {
        let now = 1_000_000.0;
        let mut blind = seat("a@x", "y2g", None, 86400.0, now);
        blind.captured_at = None;
        blind.read_at = None;
        let feed = build_feed(&[blind], "a@x", &[], None, true, vec![], now);
        let json = serde_json::to_string(&feed).unwrap();
        assert!(!json.contains("\"roomPct\":0"), "zero room must not appear: {}", json);
        assert!(feed.active.as_ref().unwrap().room_pct.is_none());
    }

    /// A reading from before the failure keeps the row looking connected, so the
    /// error has to show on its own, in the strip and on the row.
    #[test]
    fn a_cursor_sign_in_that_did_not_save_shows_in_the_panel() {
        let now = 1_000_000.0;
        let mut row = seat("cursor@tower.local", "cursor", Some(20.0), 86_400.0, now);
        row.provider = Some(Provider::Cursor);
        row.last_error = Some("Cursor's new sign-in did not save (<-25293>). Connect Cursor in Tower again.".into());
        let feed = build_feed(&[row.clone()], "", &[], None, true, vec![], now);
        let shown: Vec<_> = feed.attention.iter().filter(|a| a.dim.contains("did not save")).collect();
        assert_eq!(shown.len(), 1, "the strip is silent");
        assert!(shown[0].dim.contains("&lt;-25293&gt;"), "the page gets text, not markup");
        assert_eq!(shown[0].action.as_ref().unwrap().verb, "connect-cursor");
        let provider = feed.providers.iter().find(|p| p.key == "cursor").unwrap();
        assert!(provider.line.contains("did not save"), "{}", provider.line);
        assert_eq!(provider.action.as_ref().unwrap().verb, "connect-cursor");

        // A failure that a retry mends asks for nothing.
        row.last_error = Some("network down".into());
        let feed = build_feed(&[row], "", &[], None, true, vec![], now);
        assert!(feed.attention.is_empty());
    }

    #[test]
    fn cursor_attention_when_unconnected() {
        let now = 1_000_000.0;
        let accounts = vec![seat("a@x", "y2g", Some(30.0), 86400.0, now)];
        let feed = build_feed(&accounts, "a@x", &[], None, false, vec![], now);
        let cur = feed.attention.iter().find(|t| t.text.contains("cursor")).expect("cursor attention");
        assert_eq!(cur.action.as_ref().unwrap().verb, "connect-cursor");
        let feed2 = build_feed(&accounts, "a@x", &[], None, true, vec![], now);
        assert!(feed2.attention.iter().all(|t| !t.text.contains("cursor")));
    }

    /// A stale in-use seat has no number, so it draws no bar and no pace note
    /// either: "?" beside a filled week bar and "3 days of headroom" was the
    /// card contradicting itself.
    #[test]
    fn a_stale_active_seat_draws_no_bar_and_no_headroom() {
        let now = 1_000_000.0;
        let mut a = seat("a@x", "yaig", Some(62.0), 6.0 * 86400.0, now);
        a.captured_at = Some(now - 3600.0);
        a.read_at = Some(now - 3600.0);
        let feed = build_feed(&[a], "a@x", &[], None, true, vec![], now);
        let card = feed.active.expect("card");
        assert_eq!(card.room_pct, None);
        assert_eq!(card.week_frac, None, "no reading, no week bar");
        assert_eq!(card.five_frac, None, "no reading, no 5h bar");
        assert!(!card.week_note.contains("headroom"), "{}", card.week_note);
        assert_eq!(card.week_note, "no live reading");
    }

    /// CAN'T TELL is about the seat in use, not the panel: the sentence names
    /// that seat, while codex and devin go on showing their own live numbers.
    #[test]
    fn cant_tell_names_the_seat_without_a_reading() {
        let now = 1_000_000.0;
        let mut a = seat("a@x", "yaig", Some(62.0), 6.0 * 86400.0, now);
        a.captured_at = Some(now - 1320.0);
        let feed = build_feed(&[a], "a@x", &[], None, true, vec![], now);
        assert_eq!(feed.verdict, "canttell");
        assert!(feed.sentence.starts_with("yaig "), "{}", feed.sentence);
        assert!(feed.sentence.contains("22m"), "{}", feed.sentence);
    }

    /// A fresh capture can still be CAN'T TELL when the provider refused the seat;
    /// the sentence gives that reason, or "last one 9m ago" reads like a bug.
    #[test]
    fn cant_tell_says_when_the_seat_needs_a_login() {
        let now = 1_000_000.0;
        let mut a = seat("a@x", "yaig", Some(62.0), 6.0 * 86400.0, now);
        a.last_error = Some(tower_core::snapshot::NEEDS_LOGIN_TEXT.to_string());
        let feed = build_feed(&[a], "a@x", &[], None, true, vec![], now);
        assert_eq!(feed.verdict, "canttell");
        assert!(feed.sentence.contains("log in again"), "{}", feed.sentence);
    }

    /// yaig on 2026-12-21: the week live at 65 % used, the 5h window absent
    /// from the reply. The week answers, and the 5h row says why it is empty.
    #[test]
    fn a_live_week_without_a_5h_window_still_gives_the_verdict() {
        let now = 819_504_917.7;
        let mut a = seat("a@x", "yaig", Some(65.0), 0.0, now);
        a.weekly_resets_at = Some(820_033_200.0);
        a.captured_at = Some(819_504_867.1);
        a.read_at = None;
        a.five_hour_pct = None;
        a.five_hour_resets_at = None;
        a.scoped = vec![tower_core::ScopedLimit {
            label: "Fable".to_string(),
            percent: Some(0.0),
            resets_at: Some(820_033_200.0),
            reset: None,
        }];
        let feed = build_feed(&[a], "a@x", &[], None, true, vec![], now);
        assert_eq!(feed.verdict, "yes");
        assert!(!feed.sentence.contains("no live reading"), "{}", feed.sentence);
        let card = feed.active.expect("card");
        assert_eq!(card.room_pct, Some(35.0));
        assert_eq!(card.week_frac, Some(0.65));
        assert_eq!(card.five_frac, None);
        assert_eq!(card.five_note, "5h not reported");
    }

    /// macOS refusing the seat's key is mended by re-trust, not by a login.
    #[test]
    fn a_blocked_key_asks_for_a_re_trust() {
        let now = 1_000_000.0;
        let mut a = seat("a@x", "yaig", Some(62.0), 6.0 * 86400.0, now);
        a.last_error = Some("needs login: Keychain item Tower-seat-a@x unreadable (-25293); the Claude Code login reads it again once you sign in there".into());
        let feed = build_feed(&[a], "a@x", &[], None, true, vec![], now);
        assert!(feed.sentence.contains("press re-trust"), "{}", feed.sentence);
        assert!(!feed.sentence.contains("log in"), "{}", feed.sentence);
    }

    /// Cursor was connected once (there is a reading, now old), so "never
    /// connected" was false. The row says how old the last reading is.
    #[test]
    fn a_cursor_read_before_is_not_never_connected() {
        let now = 1_000_000.0;
        let claude = seat("a@x", "yaig", Some(30.0), 86400.0, now);
        let mut cur = seat("c@x", "y2g", Some(0.0), -86400.0, now);
        cur.provider = Some(Provider::Cursor);
        cur.captured_at = Some(now - 60.0 * 86400.0);
        let feed = build_feed(&[claude.clone(), cur], "a@x", &[], None, false, vec![], now);
        let row = feed.attention.iter().find(|t| t.text.contains("cursor")).expect("cursor row");
        assert!(!row.text.contains("never connected"), "{}", row.text);
        assert!(row.text.contains("not read since"), "{}", row.text);
        assert_eq!(row.action.as_ref().unwrap().verb, "connect-cursor");
        // With no Cursor row at all it really was never connected.
        let feed = build_feed(&[claude], "a@x", &[], None, false, vec![], now);
        assert!(feed.attention.iter().any(|t| t.text.contains("never connected")));
    }

    /// A seat whose reset already passed has refilled: it says so, and it
    /// sorts after the seats still waiting, never first with a past time.
    #[test]
    fn a_seat_past_its_reset_reads_refilled_and_sorts_last() {
        let now = 1_000_000.0;
        let accounts = vec![
            seat("a@x", "y1g", Some(0.0), -7200.0, now),
            seat("b@x", "yai1g", Some(40.0), 86400.0, now),
            seat("c@x", "yg", Some(40.0), 3.0 * 86400.0, now),
        ];
        let feed = build_feed(&accounts, "b@x", &[], None, true, vec![], now);
        let order: Vec<&str> = feed.lanes.iter().map(|l| l.nick.as_str()).collect();
        assert_eq!(order, ["yai1g", "yg", "y1g"]);
        assert!(feed.lanes[2].label.starts_with("refilled "), "{}", feed.lanes[2].label);
    }

    /// The day labels sit on local midnights, the same scale the dots use. At
    /// Monday 23:00 Tuesday starts one hour in, not a whole day in.
    #[test]
    fn day_labels_sit_on_midnights() {
        // 2026-12-21 12:00 UTC is a Monday: Tuesday starts 12 hours in.
        let now = tower_core::snapshot::unix_to_apple(1_797_854_400.0);
        let days = day_marks(now, time::UtcOffset::UTC);
        assert_eq!((days[0].label.as_str(), days[0].frac), ("Mon", 0.0));
        assert_eq!(days[1].label, "Tue");
        assert!((days[1].frac - 12.0 * 3600.0 / WEEK_SECONDS).abs() < 1e-9, "{}", days[1].frac);
        assert!(days.iter().all(|d| d.frac < 0.95), "{days:?}");
    }

    /// At 23:00 today's label and tomorrow's started 3.33 px apart. Whatever
    /// the hour, neighbours keep a label's width; tomorrow's tick stays put.
    #[test]
    fn day_labels_never_collide_near_midnight() {
        // The track is 560 px wide on the 720 px panel; the widest label,
        // "Wed" with its tick, needs under 32 px.
        let clear = |days: &[FeedDay]| days.windows(2).all(|w| (w[1].frac - w[0].frac) * 560.0 >= 32.0);
        // 2026-12-21 23:00 UTC.
        let now = tower_core::snapshot::unix_to_apple(1_797_894_000.0);
        let days = day_marks(now, time::UtcOffset::UTC);
        assert!(clear(&days), "{days:?}");
        assert_eq!(days[0].label, "Tue");
        assert!((days[0].frac - 3600.0 / WEEK_SECONDS).abs() < 1e-9, "{}", days[0].frac);
        for quarter in 0..(7 * 96) {
            let days = day_marks(now + quarter as f64 * 900.0, time::UtcOffset::UTC);
            assert!(clear(&days), "{days:?}");
        }
    }

    #[test]
    fn hero_sentence_is_time_words() {
        let now = 1_000_000.0;
        let a = seat("b@x", "yai2g", Some(5.0), 4.0 * 86400.0, now);
        let s = hero_sentence("yes", Some(&a), None, now);
        assert!(s.contains("days") || s.contains("day"), "got {}", s);
        assert!(!s.contains('%'), "hero never speaks percents: {}", s);
    }
}
