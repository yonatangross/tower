//! Threshold alerts, the quota rail, and the menubar glyph. Ported from Core.swift's
//! `Thresholds`, `Rail` and `MenubarTitle`. All pure: they mutate only the snapshot's
//! own bookkeeping and return what should be announced, so no surface ever touches a
//! notification stack from the domain layer.

use crate::snapshot::{AccountSnapshot, AppleTime, Trust};

/// Exactly ONE leading glyph: the failure marker when something is wrong, otherwise
/// the traffic light. Always carrying one is the point: bare healthy text was
/// unfindable among a screenful of status icons precisely when nothing was wrong.
pub fn menubar_glyph(pct: Option<f64>, failing: bool) -> &'static str {
    if failing {
        return "⚠️";
    }
    let Some(pct) = pct else { return "" };
    if pct >= 90.0 {
        "🔴"
    } else if pct >= 70.0 {
        "🟠"
    } else {
        "🟢"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub nickname: String,
    pub window: String,
    pub pct: f64,
    pub resets_at: Option<AppleTime>,
}

pub const THRESHOLD_LEVELS: [f64; 3] = [80.0, 95.0, 100.0];

/// Bookkeeping keys are quantised to the minute. `resets_at` comes back with
/// sub-second jitter, and whole-second keys re-armed every threshold for a window
/// that had already announced whenever the jitter crossed an integer boundary.
const KEY_QUANTUM: f64 = 60.0;

pub fn threshold_key(window: &str, resets_at_unix: Option<f64>) -> String {
    let epoch = resets_at_unix.unwrap_or(0.0);
    format!("{}@{}", window, (epoch / KEY_QUANTUM).round() as i64)
}

/// Reverses the key quantisation so the pruner can compare real dates. None for
/// anything unparseable and for pre-quantisation keys: raw seconds read back as the
/// year 58000 and would otherwise never be pruned.
pub fn expiry_of_key(k: &str, now_unix: f64) -> Option<f64> {
    let tail = k.rsplit('@').next()?;
    let q: f64 = tail.parse().ok()?;
    let d = q * KEY_QUANTUM;
    if d < now_unix + 400.0 * 86_400.0 {
        Some(d)
    } else {
        None
    }
}

/// One-time migration off the raw-seconds key format. Keys that collide once
/// quantised keep the highest level already announced, so a migrated window stays
/// silent rather than replaying 80 then 95 then 100.
///
/// `now_unix` is unix seconds; the keys store unix epochs (unlike the account rows,
/// which persist apple-time).
pub fn migrated_notified(
    notified: &std::collections::HashMap<String, f64>,
    now_unix: f64,
) -> std::collections::HashMap<String, f64> {
    let mut out = std::collections::HashMap::new();
    for (k, level) in notified {
        let Some(at) = k.find('@') else { continue };
        let Ok(raw) = k[at + 1..].parse::<f64>() else { continue };
        let window = &k[..at];
        // A raw-seconds value read as seconds lands near today; an already-quantised
        // one read the same way lands in 1970, which is how the two are told apart.
        let as_seconds = raw;
        let is_legacy = (as_seconds - now_unix).abs() < 400.0 * 86_400.0;
        let new_key = if is_legacy {
            threshold_key(window, Some(as_seconds))
        } else {
            k.clone()
        };
        let entry = out.entry(new_key).or_insert(0.0);
        if *level > *entry {
            *entry = *level;
        }
    }
    out
}

/// Pure: mutates only the snapshot's bookkeeping and returns what should be announced.
///
/// `resets_at_unix` conversion is the caller's: account rows persist apple-time,
/// but the keys quantise unix epochs. We take both clocks explicitly.
pub fn evaluate_thresholds(
    snap: &mut AccountSnapshot,
    now: AppleTime,
    now_unix: f64,
) -> Vec<Alert> {
    let mut out = Vec::new();
    snap.notified = migrated_notified(&snap.notified, now_unix);

    fn check(
        snap: &mut AccountSnapshot,
        window: &str,
        pct: Option<f64>,
        resets_at: Option<AppleTime>,
        now: AppleTime,
        out: &mut Vec<Alert>,
    ) {
        let Some(pct) = pct else { return };
        // No reset time means no window identity to key the bookkeeping on; staying
        // silent is the only safe answer.
        let Some(resets_at) = resets_at else { return };
        // A window whose reset has passed is empty, not full.
        if now >= resets_at {
            return;
        }
        let resets_unix = crate::snapshot::apple_to_unix(resets_at);
        let k = threshold_key(window, Some(resets_unix));
        let already = snap.notified.get(&k).copied().unwrap_or(0.0);
        let Some(hit) = THRESHOLD_LEVELS.iter().copied().rfind(|l| pct >= *l) else {
            return;
        };
        if hit <= already {
            return;
        }
        snap.notified.insert(k, hit);
        out.push(Alert {
            nickname: snap.nickname.clone(),
            window: window.to_string(),
            pct,
            resets_at: Some(resets_at),
        });
    }

    check(snap, "5h", snap.five_hour_pct, snap.five_hour_resets_at, now, &mut out);
    // Named per provider: "Cursor at 95% of 7d" would promise relief in a week when
    // the credits refill on the invoice boundary.
    let primary = snap.kind().primary_window_label().to_string();
    check(snap, &primary, snap.weekly_pct, snap.weekly_resets_at, now, &mut out);
    // Fable is a scoped weekly pool on Claude seats.
    let fable: Vec<(Option<f64>, Option<AppleTime>)> = snap
        .scoped
        .iter()
        .filter(|p| p.label == "Fable")
        .map(|p| (p.percent, p.resets_at))
        .collect();
    for (pct, resets) in fable {
        check(snap, "Fable", pct, resets, now, &mut out);
    }

    // Drop bookkeeping for windows that have already reset, so the dict stays small.
    snap.notified.retain(|k, _| {
        expiry_of_key(k, now_unix).map(|d| d > now_unix).unwrap_or(false)
    });
    out
}

// MARK: - The quota rail

pub const RAIL_AMBER_MARK: f64 = 80.0;
pub const RAIL_RED_MARK: f64 = 90.0;

/// Ordered low to high so a rising transition reads as `<`. The label is the exact
/// string stored in the mirror's `crossing` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RailLevel {
    None = 0,
    Amber = 1,
    Red = 2,
}

impl RailLevel {
    pub fn label(self) -> Option<&'static str> {
        match self {
            RailLevel::None => None,
            RailLevel::Amber => Some("amber"),
            RailLevel::Red => Some("red"),
        }
    }

    /// Anything unreadable degrades to none: the next evaluate rewrites it, and a
    /// one-time spurious toast beats a permanently stuck flag.
    pub fn from_field(field: Option<&str>) -> Self {
        match field {
            Some("amber") => RailLevel::Amber,
            Some("red") => RailLevel::Red,
            _ => RailLevel::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RailCrossing {
    pub nickname: String,
    pub level: RailLevel,
    pub pct: f64,
}

impl RailCrossing {
    pub fn toast_title(&self) -> String {
        format!("account {} at {} %", self.nickname, self.pct.round() as i64)
    }

    pub fn toast_body(&self) -> String {
        match self.level {
            RailLevel::Amber => format!(
                "no new stations on {}, rotation brief due at {} %",
                self.nickname, RAIL_RED_MARK as i64
            ),
            RailLevel::Red => format!("no new stations on {}, rotation brief due", self.nickname),
            RailLevel::None => String::new(),
        }
    }
}

/// Worst standing band across the two railed windows, from stored numbers. The 7d
/// meter carries no amber mark, so only the 5h reading can produce one.
pub fn rail_level(five_hour: Option<f64>, weekly: Option<f64>) -> RailLevel {
    if five_hour.unwrap_or(-1.0) >= RAIL_RED_MARK || weekly.unwrap_or(-1.0) >= RAIL_RED_MARK {
        return RailLevel::Red;
    }
    if five_hour.unwrap_or(-1.0) >= RAIL_AMBER_MARK {
        return RailLevel::Amber;
    }
    RailLevel::None
}

/// Pure: mutates only the snapshot's crossing field and returns the crossing to
/// announce, if this call observed the account rise onto a mark.
///
/// A rise is announced only when the reading that justifies it is live: a stale row
/// advancing its own stored band writes the flag silently rather than presenting an
/// old number as a fresh crossing.
pub fn evaluate_rail(snap: &mut AccountSnapshot, now: AppleTime) -> Option<RailCrossing> {
    let fh = AccountSnapshot::effective(snap.five_hour_pct, snap.five_hour_resets_at, now).0;
    let wk = AccountSnapshot::effective(snap.weekly_pct, snap.weekly_resets_at, now).0;
    let current = rail_level(fh, wk);
    let previous = RailLevel::from_field(snap.crossing.as_deref());
    snap.crossing = current.label().map(str::to_string);
    if current <= previous {
        return None;
    }
    let pct: Option<f64> = match current {
        RailLevel::None => None,
        RailLevel::Amber => {
            if snap.trust_five_hour(now) == Trust::Live {
                fh
            } else {
                None
            }
        }
        RailLevel::Red => {
            let mut readings: Vec<f64> = Vec::new();
            if let Some(v) = fh {
                if v >= RAIL_RED_MARK && snap.trust_five_hour(now) == Trust::Live {
                    readings.push(v);
                }
            }
            if let Some(v) = wk {
                if v >= RAIL_RED_MARK && snap.trust_weekly(now) == Trust::Live {
                    readings.push(v);
                }
            }
            readings.into_iter().reduce(f64::max)
        }
    };
    pct.map(|pct| RailCrossing {
        nickname: snap.nickname.clone(),
        level: current,
        pct,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::AccountSnapshot;
    use std::collections::HashMap;

    const NOW: AppleTime = 1000.0;

    fn row(nick: &str, five: Option<f64>, week: Option<f64>) -> AccountSnapshot {
        AccountSnapshot {
            email: format!("{nick}@example.com"),
            nickname: nick.to_string(),
            plan: "max".to_string(),
            tier: None,
            five_hour_pct: five,
            five_hour_resets_at: Some(NOW + 3600.0),
            weekly_pct: week,
            weekly_resets_at: Some(NOW + 86_400.0),
            five_hour_reset: None,
            weekly_reset: None,
            scoped: vec![],
            captured_at: Some(NOW - 60.0),
            last_error: None,
            notified: HashMap::new(),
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

    fn unix_now() -> f64 {
        crate::snapshot::apple_to_unix(NOW)
    }

    #[test]
    fn threshold_announces_once_per_window_per_level() {
        let mut r = row("a", Some(82.0), Some(30.0));
        let fired = evaluate_thresholds(&mut r, NOW, unix_now());
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].window, "5h");
        // Second evaluate at the same pct: nothing new.
        let fired = evaluate_thresholds(&mut r, NOW, unix_now());
        assert!(fired.is_empty());
        // Rising to 95 announces the next level.
        r.five_hour_pct = Some(96.0);
        let fired = evaluate_thresholds(&mut r, NOW, unix_now());
        assert_eq!(fired.len(), 1);
    }

    #[test]
    fn threshold_silent_without_reset_time() {
        let mut r = row("a", Some(96.0), Some(30.0));
        r.five_hour_resets_at = None;
        let fired = evaluate_thresholds(&mut r, NOW, unix_now());
        assert!(fired.is_empty(), "no reset time, no window identity, silence");
    }

    #[test]
    fn threshold_silent_after_reset_passed() {
        let mut r = row("a", Some(96.0), Some(30.0));
        r.five_hour_resets_at = Some(NOW - 1.0);
        let fired = evaluate_thresholds(&mut r, NOW, unix_now());
        assert!(fired.is_empty(), "a window whose reset passed is empty, not full");
    }

    #[test]
    fn quantized_keys_survive_jitter() {
        // Two reset times one second apart must mint ONE key, not two.
        let k1 = threshold_key("7d", Some(1_785_383_999.4));
        let k2 = threshold_key("7d", Some(1_785_384_000.2));
        assert_eq!(k1, k2);
    }

    #[test]
    fn rail_rises_amber_then_red_and_is_silent_falling() {
        let mut r = row("a", Some(83.0), Some(20.0));
        let crossing = evaluate_rail(&mut r, NOW);
        assert!(crossing.is_some());
        assert_eq!(crossing.as_ref().unwrap().level, RailLevel::Amber);
        assert_eq!(r.crossing.as_deref(), Some("amber"));
        // Same band again: nothing.
        assert!(evaluate_rail(&mut r, NOW).is_none());
        // Rise to red.
        r.five_hour_pct = Some(91.0);
        let crossing = evaluate_rail(&mut r, NOW);
        assert_eq!(crossing.as_ref().unwrap().level, RailLevel::Red);
        // Falling is silent and rewrites the field.
        r.five_hour_pct = Some(10.0);
        assert!(evaluate_rail(&mut r, NOW).is_none());
        assert_eq!(r.crossing, None);
    }

    #[test]
    fn rail_weekly_only_never_ambers() {
        assert_eq!(rail_level(None, Some(85.0)), RailLevel::None);
        assert_eq!(rail_level(None, Some(91.0)), RailLevel::Red);
    }

    #[test]
    fn rail_stale_reading_writes_flag_without_announcing() {
        let mut r = row("a", Some(91.0), Some(20.0));
        r.captured_at = Some(NOW - 7200.0); // stale
        let crossing = evaluate_rail(&mut r, NOW);
        assert!(crossing.is_none(), "stale rows write the flag silently");
        assert_eq!(r.crossing.as_deref(), Some("red"));
    }

    #[test]
    fn menubar_glyph_rules() {
        assert_eq!(menubar_glyph(Some(50.0), true), "⚠️");
        assert_eq!(menubar_glyph(Some(50.0), false), "🟢");
        assert_eq!(menubar_glyph(Some(75.0), false), "🟠");
        assert_eq!(menubar_glyph(Some(95.0), false), "🔴");
        assert_eq!(menubar_glyph(None, false), "");
    }
}
