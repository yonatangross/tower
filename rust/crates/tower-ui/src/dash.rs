//! The dashboard data layer: everything the week-dial window draws, assembled
//! as pure values so the whole surface is testable without a screen. The
//! design source is approved-design/mockup-v2-dashboard.txt; nothing here
//! invents a number the machine does not already carry.

use tower_core::advice::{switch_away, Advice};
use tower_core::pace::{self, Burn, PaceSample};
use tower_core::snapshot::{AccountSnapshot, AppleTime, CAPPED_PCT};
use tower_core::Provider;

/// Even burn for the weekly window in percent-per-hour at size 1x: 100% of
/// the window spread over 168 hours. A seat's measured weekly rate divided by
/// this (scaled by the seat size) is the "Nx the even rate" multiple.
pub const WEEK_HOURS: f64 = 168.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Green stay state: on the best seat.
    Yes,
    /// Orange act state: the active seat crossed the switch mark.
    Switch,
    /// Nothing claimable: no live reading on any seat.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Headline {
    pub verdict: Verdict,
    pub nick: String,
    /// Room left in the weekly window as a percent, None when unknown.
    pub week_room_pct: Option<f64>,
    /// Measured burn as a multiple of the even rate, None when pace unknown.
    pub burn_multiple: Option<f64>,
    /// Seconds the seat lasts at the measured burn, None when unknown.
    pub runout_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionLine {
    /// "Next: Switch to <nick> with /login, then refresh" plus the button.
    SwitchTo { nick: String },
    /// "Next: Stay on <nick>, 7d resets <when>".
    StayOn { nick: String, resets_at: Option<AppleTime> },
    /// Nothing to advise: no live seat or everything resting.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SeatChip {
    InUse,
    Ready,
    Full,
}

#[derive(Debug, Clone)]
pub struct SeatRow {
    pub nick: String,
    pub model: Option<String>,
    /// Seconds since the last successful read, for "read 5m ago".
    pub read_age_seconds: Option<f64>,
    pub resets_at: Option<AppleTime>,
    /// Room left percent of the weekly window; None renders "?", never zero.
    pub room_pct: Option<f64>,
    /// Past the cap the row reads "N% left, capped" in red.
    pub capped: bool,
    pub chip: SeatChip,
}

#[derive(Debug, Clone)]
pub struct ProviderSection {
    pub provider: Provider,
    pub title: String,
    pub seat_count: usize,
    pub in_use: usize,
    pub ready: usize,
    pub full: usize,
    pub rows: Vec<SeatRow>,
}

/// One ring of the week dial. `room_pct` drives the color along the arc in
/// the drawing layer; here the ring is pure data.
#[derive(Debug, Clone)]
pub struct DialRing {
    pub provider: Provider,
    pub nick: String,
    pub room_pct: Option<f64>,
    pub resets_at: Option<AppleTime>,
    pub capped: bool,
    /// Outer-to-inner ordering position; Claude seats are the outer rings.
    pub order: usize,
}

#[derive(Debug, Clone)]
pub struct Countdown {
    pub seconds: f64,
    pub nick: String,
    pub resets_at: AppleTime,
}

#[derive(Debug, Clone)]
pub struct DashModel {
    pub headline: Headline,
    pub action: ActionLine,
    pub sections: Vec<ProviderSection>,
    pub rings: Vec<DialRing>,
    pub countdown: Option<Countdown>,
    pub read_age_seconds: Option<f64>,
}

fn room_of(a: &AccountSnapshot, now: AppleTime) -> Option<f64> {
    a.trusted_used_pct(now).map(|used| (100.0 - used).max(0.0))
}

fn is_full(a: &AccountSnapshot, now: AppleTime) -> bool {
    a.trusted_used_pct(now).map(|u| u >= CAPPED_PCT).unwrap_or(false)
}

fn is_ready(a: &AccountSnapshot, now: AppleTime) -> bool {
    a.is_recommendable(now) && !is_full(a, now)
}

fn read_age(a: &AccountSnapshot, now: AppleTime) -> Option<f64> {
    a.read_at.or(a.captured_at).map(|t| (now - t).max(0.0))
}

fn seat_row(a: &AccountSnapshot, now: AppleTime, active_email: &str) -> SeatRow {
    let chip = if a.email == active_email {
        SeatChip::InUse
    } else if is_full(a, now) {
        SeatChip::Full
    } else {
        SeatChip::Ready
    };
    SeatRow {
        nick: a.nickname.clone(),
        model: a.model.clone(),
        read_age_seconds: read_age(a, now),
        resets_at: a.weekly_resets_at,
        room_pct: room_of(a, now),
        capped: is_full(a, now),
        chip,
    }
}

/// The burn multiple of even pace for the headline: the measured weekly
/// percent-per-hour against what an even burn would spend in one hour,
/// scaled by the seat size. Pace unknown reads as None, never zero.
pub fn burn_multiple(burn: Option<&Burn>) -> Option<f64> {
    let rate = burn?.weekly_per_hour?;
    let size = burn?.size.unwrap_or(1.0);
    let even = 100.0 / WEEK_HOURS * size;
    if even <= 0.0 {
        return None;
    }
    Some(rate / even)
}

/// Assemble everything the window draws. `active_email` is the seat the CLI
/// currently holds; empty means the active seat could not be established.
pub fn assemble(
    accounts: &[AccountSnapshot],
    active_email: &str,
    samples: &[PaceSample],
    advice: Option<&Advice>,
    switch_threshold_pct: f64,
    now: AppleTime,
) -> DashModel {
    let active = accounts
        .iter()
        .find(|a| a.email == active_email && a.kind() == Provider::Claude)
        .or_else(|| accounts.iter().find(|a| a.kind() == Provider::Claude));

    let burn = active.and_then(|a| pace::burn(samples, pace::size_of(a), now));

    let headline = match active {
        Some(a) => {
            let verdict = match advice {
                Some(Advice::SwitchTo { .. }) => Verdict::Switch,
                Some(Advice::Stay { .. }) => Verdict::Yes,
                _ => {
                    if a.trusted_used_pct(now).is_some() {
                        Verdict::Yes
                    } else {
                        Verdict::Unknown
                    }
                }
            };
            Headline {
                verdict,
                nick: a.nickname.clone(),
                week_room_pct: room_of(a, now),
                burn_multiple: burn_multiple(burn.as_ref()),
                runout_seconds: burn.as_ref().and_then(|b| pace::lasts_for(a, b, now)),
            }
        }
        None => Headline {
            verdict: Verdict::Unknown,
            nick: String::new(),
            week_room_pct: None,
            burn_multiple: None,
            runout_seconds: None,
        },
    };

    let switch = switch_away(
        active_email,
        accounts,
        switch_threshold_pct,
        tower_core::snapshot::RestRule::Either,
        now,
        burn.as_ref(),
    );
    let action = match (advice, &switch) {
        (Some(Advice::SwitchTo { nick, .. }), _) => ActionLine::SwitchTo { nick: nick.clone() },
        (_, Some(sw)) => match &sw.target {
            Some(t) => ActionLine::SwitchTo {
                nick: t.nickname.clone(),
            },
            None => ActionLine::None,
        },
        _ => match active {
            Some(a) if headline.verdict == Verdict::Yes => ActionLine::StayOn {
                nick: a.nickname.clone(),
                resets_at: a.weekly_resets_at,
            },
            _ => ActionLine::None,
        },
    };

    let mut sections: Vec<ProviderSection> = Vec::new();
    for provider in [
        Provider::Claude,
        Provider::Codex,
        Provider::Cursor,
        Provider::Openrouter,
        Provider::Agy,
    ] {
        let rows: Vec<&AccountSnapshot> = accounts
            .iter()
            .filter(|a| a.kind() == provider)
            .collect();
        if rows.is_empty() {
            continue;
        }
        let title = match provider {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
            Provider::Cursor => "Cursor",
            Provider::Openrouter => "OpenRouter",
            Provider::Agy => "Antigravity",
            _ => "Other",
        }
        .to_string();
        let seat_rows: Vec<SeatRow> = rows.iter().map(|a| seat_row(a, now, active_email)).collect();
        sections.push(ProviderSection {
            provider,
            title,
            seat_count: rows.len(),
            in_use: seat_rows.iter().filter(|r| r.chip == SeatChip::InUse).count(),
            ready: seat_rows.iter().filter(|r| r.chip == SeatChip::Ready).count(),
            full: seat_rows.iter().filter(|r| r.chip == SeatChip::Full).count(),
            rows: seat_rows,
        });
    }

    let mut order = 0;
    let mut rings: Vec<DialRing> = Vec::new();
    for provider in [
        Provider::Claude,
        Provider::Codex,
        Provider::Cursor,
        Provider::Agy,
        Provider::Openrouter,
    ] {
        for a in accounts.iter().filter(|a| a.kind() == provider) {
            rings.push(DialRing {
                provider,
                nick: a.nickname.clone(),
                room_pct: room_of(a, now),
                resets_at: a.weekly_resets_at,
                capped: is_full(a, now),
                order,
            });
            order += 1;
        }
    }

    let countdown = accounts
        .iter()
        .filter(|a| is_full(a, now))
        .filter_map(|a| {
            a.weekly_resets_at.and_then(|t| {
                if t > now {
                    Some((t, a))
                } else {
                    None
                }
            })
        })
        .min_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(t, a)| Countdown {
            seconds: t - now,
            nick: a.nickname.clone(),
            resets_at: t,
        });

    let read_age_seconds = active.and_then(|a| read_age(a, now));

    DashModel {
        headline,
        action,
        sections,
        rings,
        countdown,
        read_age_seconds,
    }
}

/// Compact duration for the run-out words: 10h, 3d, 45m.
pub fn short_duration(seconds: f64) -> String {
    if seconds >= 86400.0 {
        format!("{:.0}d", seconds / 86400.0)
    } else if seconds >= 3600.0 {
        format!("{:.0}h", seconds / 3600.0)
    } else {
        format!("{:.0}m", (seconds / 60.0).max(1.0))
    }
}

/// The headline sentence in the design's shape: "<nick>, N% left of the
/// week, burning N.Nx the even rate, runs out in ~Xh" with unknowns named.
pub fn headline_text(h: &Headline) -> String {
    let room = h
        .week_room_pct
        .map(|p| format!("{:.0}% left of the week", p))
        .unwrap_or_else(|| "week unknown".to_string());
    let pace_words = match h.burn_multiple {
        Some(m) if m >= 1.15 => format!("burning {:.1}x the even rate", m),
        Some(_) => "on even pace".to_string(),
        None => "pace unknown".to_string(),
    };
    let runout = match h.runout_seconds {
        Some(s) => format!("runs out in ~{}", short_duration(s)),
        None => "run-out unknown".to_string(),
    };
    if h.nick.is_empty() {
        return format!("{}, {}", pace_words, runout);
    }
    format!("{}, {}, {}, {}", h.nick, room, pace_words, runout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_core::snapshot::AccountSnapshot;

    fn seat(email: &str, nick: &str, weekly_pct: Option<f64>, resets_in: f64, now: AppleTime) -> AccountSnapshot {
        let mut a = AccountSnapshot {
            email: email.to_string(),
            nickname: nick.to_string(),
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
            notified: Default::default(),
            provider: None,
            credit_balance: None,
            balance_usd: None,
            available_pct: None,
            crossing: None,
            model: None,
            source: None,
            read_at: None,
        };
        a.provider = Some(Provider::Claude);
        a.weekly_pct = weekly_pct;
        a.weekly_resets_at = Some(now + resets_in);
        a.five_hour_pct = weekly_pct;
        a.five_hour_resets_at = Some(now + 3600.0);
        a.captured_at = Some(now - 60.0);
        a.read_at = Some(now - 60.0);
        a
    }

    #[test]
    fn switch_state_names_target_and_verdict() {
        let now = 1_000_000.0;
        let active = seat("a@x", "y2g", Some(90.0), 86400.0, now);
        let ready = seat("b@x", "yai2g", Some(5.0), 400000.0, now);
        let accounts = vec![active, ready];
        let advice = Advice::SwitchTo {
            nick: "yai2g".to_string(),
            pct: Some(95.0),
        };
        let model = assemble(&accounts, "a@x", &[], Some(&advice), 90.0, now);
        assert_eq!(model.headline.verdict, Verdict::Switch);
        assert_eq!(model.headline.nick, "y2g");
        assert_eq!(model.action, ActionLine::SwitchTo { nick: "yai2g".to_string() });
        let claude = model.sections.iter().find(|s| s.provider == Provider::Claude).unwrap();
        assert_eq!(claude.in_use, 1);
        assert_eq!(claude.ready, 1);
    }

    #[test]
    fn yes_state_stays_and_counts() {
        let now = 1_000_000.0;
        let active = seat("b@x", "yai2g", Some(5.0), 400000.0, now);
        let accounts = vec![active];
        let advice = Advice::Stay {
            nick: "yai2g".to_string(),
            pct: Some(5.0),
            next: None,
        };
        let model = assemble(&accounts, "b@x", &[], Some(&advice), 90.0, now);
        assert_eq!(model.headline.verdict, Verdict::Yes);
        assert_eq!(
            model.action,
            ActionLine::StayOn {
                nick: "yai2g".to_string(),
                resets_at: Some(now + 400000.0)
            }
        );
        assert!(model.countdown.is_none());
    }

    #[test]
    fn capped_seat_feeds_the_countdown() {
        let now = 1_000_000.0;
        let mut full = seat("c@x", "yaig", Some(97.0), 3.0 * 86400.0, now);
        full.weekly_pct = Some(97.0);
        let accounts = vec![full];
        let model = assemble(&accounts, "", &[], None, 90.0, now);
        let cd = model.countdown.expect("a full seat with a future reset counts down");
        assert_eq!(cd.nick, "yaig");
        assert!((cd.seconds - 3.0 * 86400.0).abs() < 1.0);
    }

    #[test]
    fn unknown_never_zero() {
        let now = 1_000_000.0;
        let mut blind = seat("a@x", "y2g", None, 86400.0, now);
        blind.weekly_pct = None;
        blind.five_hour_pct = None;
        blind.captured_at = None;
        blind.read_at = None;
        let accounts = vec![blind];
        let model = assemble(&accounts, "a@x", &[], None, 90.0, now);
        assert_eq!(model.headline.week_room_pct, None);
        assert_eq!(model.headline.burn_multiple, None);
        let text = headline_text(&model.headline);
        assert!(text.contains("pace unknown"));
        assert!(text.contains("run-out unknown"));
        assert!(!text.contains("0%"));
    }

    #[test]
    fn burn_multiple_scales_by_size() {
        // 5x seat: even rate is 5 * 100/168 ≈ 2.976 pct/hour. A measured rate
        // of 8.928 is exactly 3x even.
        let burn = Burn {
            five_hour_per_hour: None,
            weekly_per_hour: Some(8.928),
            size: Some(5.0),
        };
        let m = burn_multiple(Some(&burn)).unwrap();
        assert!((m - 3.0).abs() < 0.01, "got {}", m);
        assert_eq!(burn_multiple(None), None);
        assert_eq!(
            burn_multiple(Some(&Burn { five_hour_per_hour: None, weekly_per_hour: None, size: Some(5.0) })),
            None
        );
    }

    #[test]
    fn rings_order_claude_outer() {
        let now = 1_000_000.0;
        let mut codex = seat("d@x", "yaig-codex", Some(50.0), 86400.0, now);
        codex.provider = Some(Provider::Codex);
        let claude = seat("a@x", "y2g", Some(30.0), 86400.0, now);
        let accounts = vec![codex, claude];
        let model = assemble(&accounts, "", &[], None, 90.0, now);
        let first = model.rings.first().unwrap();
        assert_eq!(first.provider, Provider::Claude);
        assert_eq!(first.order, 0);
    }
}
