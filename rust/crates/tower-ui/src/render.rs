//! The panel text grid, pure functions over store state. These render the
//! approved design (approved-design/mockup.txt) literally: the AppKit shell
//! places each returned line in a monospaced row and nothing else, so what
//! the tests pin here is exactly what the operator approved.

use tower_core::pace::Burn;
use tower_core::{AccountSnapshot, AppleTime, Provider};

/// The bar is twenty cells for a quota window, ten for a money row. A
/// reading Tower could not take is never zero: unknown pct means an
/// empty bar and a "?" in the number column, per the repo rule.
pub fn bar(pct: Option<f64>, width: usize) -> String {
    let Some(p) = pct else {
        return "░".repeat(width);
    };
    let filled = ((p.clamp(0.0, 100.0) / 100.0) * width as f64).round() as usize;
    format!("{}{}", "▓".repeat(filled), "░".repeat(width - filled))
}

pub fn pct_text(pct: Option<f64>) -> String {
    match pct {
        Some(p) => format!("{:.0}%", p),
        None => "?".to_string(),
    }
}

/// Reset text relative to now: same day reads "14:00 (1h 12m)", a later
/// day reads "Thu 04:00". Apple-epoch seconds in, wall-clock-ish text out
/// using civil-time conversion that needs no timezone database: the menu
/// bar rounds to the hour, so UTC versus local shifts the text by whole
/// hours only and the relative countdown is exact either way.
pub fn reset_text(resets_at: Option<AppleTime>, now: AppleTime) -> String {
    let Some(t) = resets_at else {
        return String::new();
    };
    let unix = t + tower_core::APPLE_EPOCH_OFFSET;
    let now_unix = now + tower_core::APPLE_EPOCH_OFFSET;
    let secs_in_day = 86_400.0;
    let day_of = |u: f64| (u / secs_in_day).floor() as i64;
    let tod = unix % secs_in_day;
    let hour = (tod / 3600.0).floor() as i64;
    let minute = ((tod % 3600.0) / 60.0).floor() as i64;
    let same_day = day_of(unix) == day_of(now_unix);
    let weekdays = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    // 1970-01-01 was a Thursday; day 0 indexes the array above.
    let weekday = weekdays[((day_of(unix) % 7) + 7) as usize % 7];
    if same_day {
        let left = (t - now).max(0.0);
        let h = (left / 3600.0).floor() as i64;
        let m = ((left % 3600.0) / 60.0).floor() as i64;
        format!("resets {:02}:{:02} ({}h {:02}m)", hour, minute, h, m)
    } else {
        format!("resets {} {:02}:{:02}", weekday, hour, minute)
    }
}

/// The pace row of the approved design: the needle marks even burn inside
/// the window, the marker where usage actually is. Usage ahead of the
/// needle is burning faster than the window refills.
pub fn pace_line(progress: f64, pct: f64, ahead: bool, note: &str) -> String {
    let width = 20usize;
    let needle = ((progress.clamp(0.0, 1.0)) * (width - 1) as f64).round() as usize;
    let marker = ((pct.clamp(0.0, 100.0) / 100.0) * (width - 1) as f64).round() as usize;
    let mut chars: Vec<char> = "━".repeat(width).chars().collect();
    chars[needle.min(width - 1)] = '╸';
    if marker != needle && marker < width {
        chars[marker] = '▪';
    }
    let line: String = chars.iter().collect();
    if ahead {
        format!("{}  ahead: {}", line, note)
    } else {
        format!("{}  on pace, {}", line, note)
    }
}

/// Progress through a window: 0 at reset, 1 at the next reset. The binding
/// window for pace is the five-hour one when live, else weekly.
pub fn window_progress(resets_at: Option<AppleTime>, window_secs: f64, now: AppleTime) -> Option<f64> {
    let reset = resets_at?;
    let remaining = reset - now;
    if remaining <= 0.0 || remaining > window_secs {
        return None;
    }
    Some(1.0 - remaining / window_secs)
}

/// The menubar title: one percentage, the worst window of the active seat,
/// three glyph states per the approved design.
pub fn menubar_title(active: Option<&AccountSnapshot>, ahead: bool) -> String {
    let Some(a) = active else {
        return "⌂ --".to_string();
    };
    let worst = [a.five_hour_pct, a.weekly_pct]
        .into_iter()
        .flatten()
        .fold(None::<f64>, |acc, p| Some(acc.map_or(p, |m: f64| m.max(p))));
    let arrow = if ahead { "↗" } else { "" };
    match worst {
        None => "⌂ ?".to_string(),
        Some(p) if p >= 95.0 => "⌂ zzz".to_string(),
        Some(p) => format!("⌂ {:.0}%{}", p, arrow),
    }
}

/// One seat's rows in the approved shape: the header line with the glyph
/// and worst pct at the right edge, then the window lines, then pace.
pub fn seat_rows(a: &AccountSnapshot, active: bool, burn: Option<&Burn>, now: AppleTime) -> Vec<String> {
    if let Some(err) = &a.last_error {
        // Error rows render the header plus the error sentence wrapped to
        // the panel width, per the approved unreadable-seat row.
        let mut rows = vec![format!("{} · {}", a.nickname, a.plan)];
        let mut line = String::new();
        for word in err.split_whitespace() {
            if line.len() + word.len() + 1 > 44 {
                rows.push(line.trim_end().to_string());
                line = String::new();
            }
            line.push_str(word);
            line.push(' ');
        }
        if !line.trim().is_empty() {
            rows.push(line.trim_end().to_string());
        }
        return rows;
    }
    let worst = [a.five_hour_pct, a.weekly_pct]
        .into_iter()
        .flatten()
        .fold(None::<f64>, |acc, p| Some(acc.map_or(p, |m: f64| m.max(p))));
    let tag = if active { " · ACTIVE" } else { "" };
    let mut rows = vec![format!(
        "{} · {}{}    ⌂ {}",
        a.nickname,
        a.plan,
        tag,
        pct_text(worst)
    )];
    if a.five_hour_pct.is_some() || a.five_hour_resets_at.is_some() {
        rows.push(format!(
            "5h      {}  {:>4}   {}",
            bar(a.five_hour_pct, 20),
            pct_text(a.five_hour_pct),
            reset_text(a.five_hour_resets_at, now)
        ));
    }
    if a.weekly_pct.is_some() || a.weekly_resets_at.is_some() {
        rows.push(format!(
            "weekly  {}  {:>4}   {}",
            bar(a.weekly_pct, 20),
            pct_text(a.weekly_pct),
            reset_text(a.weekly_resets_at, now)
        ));
    }
    if let Some(b) = burn {
        // The binding window is the live five-hour one when it exists.
        let window_secs = 5.0 * 3600.0;
        if let (Some(pct), Some(prog)) = (
            a.five_hour_pct,
            window_progress(a.five_hour_resets_at, window_secs, now),
        ) {
            let even = 100.0 / (window_secs / 3600.0); // pct per hour at dead-even pace
            let ahead = b.five_hour_per_hour.map(|r| r > even * 1.15).unwrap_or(false);
            let note = if ahead {
                match tower_core::pace::lasts_for(a, b, now) {
                    Some(secs) if secs.is_finite() => format!("hits the wall in ~{:.0}h", secs / 3600.0),
                    _ => "faster than refill".to_string(),
                }
            } else {
                match tower_core::pace::lasts_for(a, b, now) {
                    Some(secs) if secs.is_finite() => format!("{:.0}h of headroom", secs / 3600.0),
                    _ => "outlasts the reset".to_string(),
                }
            };
            rows.push(format!("pace    {}", pace_line(prog, pct, ahead, &note)));
        }
    }
    rows
}

/// A provider row below the first rule. Money renders as dollars per the
/// approved decision that money never competes for a seat.
pub fn provider_row(a: &AccountSnapshot, now: AppleTime) -> Vec<String> {
    match a.kind() {
        Provider::Cursor => {
            if a.last_error.is_some() {
                vec!["cursor              Connect Cursor in Tower →".to_string()]
            } else {
                vec![format!(
                    "cursor    weekly  {}  {:>4}  {}",
                    bar(a.weekly_pct, 10),
                    pct_text(a.weekly_pct),
                    reset_text(a.weekly_resets_at, now)
                )]
            }
        }
        Provider::Codex => vec![format!(
            "codex     weekly  {}  {:>4}  {}",
            bar(a.weekly_pct, 10),
            pct_text(a.weekly_pct),
            reset_text(a.weekly_resets_at, now)
        )],
        _ => {
            let _ = now;
            vec![format!("{} · {}", a.nickname, a.plan)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_fills_in_proportion() {
        assert_eq!(bar(Some(50.0), 20), "▓▓▓▓▓▓▓▓▓▓░░░░░░░░░░");
        assert_eq!(bar(Some(0.0), 20), "░".repeat(20));
        assert_eq!(bar(Some(100.0), 20), "▓".repeat(20));
        assert_eq!(bar(None, 20), "░".repeat(20), "unknown is empty, never zero-looking full");
    }

    #[test]
    fn unknown_pct_reads_question_mark() {
        assert_eq!(pct_text(None), "?");
        assert_eq!(pct_text(Some(42.0)), "42%");
    }

    #[test]
    fn menubar_title_states() {
        assert_eq!(menubar_title(None, false), "⌂ --");
    }

    #[test]
    fn reset_same_day_counts_down() {
        let now = 1_000_000.0;
        let reset = now + 3600.0 + 12.0 * 60.0;
        let text = reset_text(Some(reset), now);
        assert!(text.contains("(1h 12m)"), "got: {text}");
        assert!(text.starts_with("resets "));
    }

    #[test]
    fn reset_other_day_names_the_weekday() {
        let now = 1_000_000.0;
        let reset = now + 3.0 * 86_400.0;
        let text = reset_text(Some(reset), now);
        assert!(!text.contains('('), "far resets drop the countdown: {text}");
    }
}
