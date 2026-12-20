//! What a row must look like on disk.
//!
//! `quota-cache.json` is read by tools that do not look at `resetsAt`: the
//! quota hook blocks a prompt on the raw percentage. So an expired window is
//! written as 0 with a marker saying the zero came from the clock, not from a
//! capture. Trust is untouched: `capturedAt` still says how old the reading is.

use crate::snapshot::{AccountSnapshot, AppleTime};

/// Zero every window whose reset has passed and recompute the markers. They are
/// never carried over: a new capture of the same window clears them.
pub fn normalized_for_persistence(row: &AccountSnapshot, now: AppleTime) -> AccountSnapshot {
    let mut out = row.clone();
    let five = AccountSnapshot::effective(row.five_hour_pct, row.five_hour_resets_at, now);
    out.five_hour_pct = five.0;
    out.five_hour_reset = five.1.then_some(true);
    let week = AccountSnapshot::effective(row.weekly_pct, row.weekly_resets_at, now);
    out.weekly_pct = week.0;
    out.weekly_reset = week.1.then_some(true);
    for limit in &mut out.scoped {
        let value = AccountSnapshot::effective(limit.percent, limit.resets_at, now);
        limit.percent = value.0;
        limit.reset = value.1.then_some(true);
    }
    reject_out_of_range(&mut out);
    out
}

/// A percentage outside 0 to 100 is withheld with its reason, never written
/// and never clamped: readers compute room as 100 minus it, so 734 would pose
/// as a full seat while it is really a broken reading.
fn reject_out_of_range(row: &mut AccountSnapshot) {
    let mut rejected: Vec<String> = Vec::new();
    let mut check = |name: &str, value: &mut Option<f64>| {
        if let Some(pct) = value.filter(|p| !(0.0..=100.0).contains(p)) {
            rejected.push(format!("{name} {pct:.2}"));
            *value = None;
        }
    };
    check("fiveHourPct", &mut row.five_hour_pct);
    check("weeklyPct", &mut row.weekly_pct);
    check("availablePct", &mut row.available_pct);
    for limit in &mut row.scoped {
        let name = format!("scoped \"{}\"", limit.label);
        check(&name, &mut limit.percent);
    }
    if rejected.is_empty() {
        return;
    }
    let note = format!("withheld pct outside 0 to 100: {}", rejected.join(", "));
    row.last_error = Some(match row.last_error.take() {
        Some(e) => format!("{e} {note}"),
        None => note,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> AccountSnapshot {
        serde_json::from_value(serde_json::json!({
            "email": "work@example.com", "nickname": "work", "plan": "max",
            "fiveHourPct": 91.0, "fiveHourResetsAt": 100.0,
            "weeklyPct": 40.0, "weeklyResetsAt": 9_000.0,
            "scoped": [{"label": "Fable", "percent": 77.0, "resetsAt": 100.0}],
            "capturedAt": 50.0, "notified": {}
        }))
        .unwrap()
    }

    #[test]
    fn a_passed_reset_is_written_as_a_marked_zero() {
        let out = normalized_for_persistence(&row(), 200.0);
        assert_eq!(
            (out.five_hour_pct, out.five_hour_reset),
            (Some(0.0), Some(true))
        );
        assert_eq!(
            (out.scoped[0].percent, out.scoped[0].reset),
            (Some(0.0), Some(true))
        );
        assert_eq!((out.weekly_pct, out.weekly_reset), (Some(40.0), None));
        assert_eq!(out.captured_at, Some(50.0), "the capture keeps its own age");
    }

    #[test]
    fn a_missing_reading_stays_missing_and_old_markers_clear() {
        let mut r = row();
        r.five_hour_pct = None;
        r.weekly_reset = Some(true);
        let out = normalized_for_persistence(&r, 200.0);
        assert_eq!(
            (out.five_hour_pct, out.five_hour_reset),
            (None, None),
            "unknown, never zero"
        );
        assert_eq!(out.weekly_reset, None);
    }

    #[test]
    fn an_impossible_percentage_is_withheld_with_its_reason() {
        let mut r = row();
        r.weekly_pct = Some(734.48);
        let out = normalized_for_persistence(&r, 60.0);
        assert_eq!(out.weekly_pct, None);
        assert!(out.last_error.unwrap().contains("weeklyPct 734.48"));
        assert_eq!(out.five_hour_pct, Some(91.0));
    }
}
