use crate::provider::Provider;
use crate::snapshot::{
    age_of, AccountSnapshot, AppleTime, RestReason, RestRule, Trust, CAPPED_PCT,
};

/// The operator's switch mark: the binding window percent at which Tower advises moving.
pub const SWITCH_THRESHOLD_DEFAULT_PCT: f64 = 80.0;

/// The limit that explains the room shown for a seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingLimit {
    Fable,
    SevenDay,
    FiveHour,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BindingQuota {
    pub limit: BindingLimit,
    pub percent: f64,
    pub resets_at: Option<AppleTime>,
    pub did_reset: bool,
}

impl BindingQuota {
    /// The persisted weekly field represents a Cursor billing month, not a seven-day
    /// quota. Binding text must follow the provider's published clock.
    pub fn label_for(&self, kind: Provider) -> String {
        match self.limit {
            BindingLimit::SevenDay => kind.primary_window_label().to_string(),
            BindingLimit::FiveHour => {
                if kind.is_agent_lane() {
                    kind.primary_window_label().to_string()
                } else {
                    "5h".to_string()
                }
            }
            BindingLimit::Fable => "Fable".to_string(),
        }
    }
}

impl AccountSnapshot {
    /// Selects the one quota the seat row must name. At a Fable cap the model-specific
    /// window is the immediate constraint; otherwise an exhausted 7d window wins over 5h.
    /// With no cap, use the more-used aggregate as the useful room estimate.
    pub fn binding_quota(&self, now: AppleTime) -> Option<BindingQuota> {
        if let Some(fable) = self.fable_scope() {
            let value = AccountSnapshot::effective(fable.percent, fable.resets_at, now);
            if AccountSnapshot::trust(fable.percent, fable.resets_at, self.captured_at, now)
                == Trust::Live
                && value.0.unwrap_or(0.0) >= 100.0
            {
                return Some(BindingQuota {
                    limit: BindingLimit::Fable,
                    percent: value.0.unwrap_or(0.0),
                    resets_at: fable.resets_at,
                    did_reset: value.1,
                });
            }
        }

        let weekly = self.effective_weekly(now);
        if let Some(pct) = weekly.0 {
            if pct >= CAPPED_PCT {
                return Some(BindingQuota {
                    limit: BindingLimit::SevenDay,
                    percent: pct,
                    resets_at: self.weekly_resets_at,
                    did_reset: weekly.1,
                });
            }
        }
        let five_hour = self.effective_five_hour(now);
        let has_short = self.kind().has_five_hour_window()
            || (self.kind().is_agent_lane() && five_hour.0.is_some());
        if has_short {
            if let Some(pct) = five_hour.0 {
                if pct >= CAPPED_PCT {
                    return Some(BindingQuota {
                        limit: BindingLimit::FiveHour,
                        percent: pct,
                        resets_at: self.five_hour_resets_at,
                        did_reset: five_hour.1,
                    });
                }
            }
        }

        match (weekly.0, five_hour.0) {
            (Some(w), Some(f)) if w >= f => Some(BindingQuota {
                limit: BindingLimit::SevenDay,
                percent: w,
                resets_at: self.weekly_resets_at,
                did_reset: weekly.1,
            }),
            (_, Some(f)) if has_short => Some(BindingQuota {
                limit: BindingLimit::FiveHour,
                percent: f,
                resets_at: self.five_hour_resets_at,
                did_reset: five_hour.1,
            }),
            (Some(w), _) => Some(BindingQuota {
                limit: BindingLimit::SevenDay,
                percent: w,
                resets_at: self.weekly_resets_at,
                did_reset: weekly.1,
            }),
            _ => None,
        }
    }

    /// A binding marker is a present-tense claim: stale and missing rows may not borrow it.
    pub fn presentable_binding_quota(&self, now: AppleTime) -> Option<BindingQuota> {
        if !self.is_recommendable(now) {
            return None;
        }
        self.binding_quota(now)
    }

    /// A capped Fable bucket does not stop Opus or Sonnet. Aggregate caps do.
    /// Returns what the seat is still usable for: "Auto", "Opus / Sonnet" or "none".
    pub fn binding_usable_for(&self, now: AppleTime) -> Option<&'static str> {
        let binding = self.binding_quota(now)?;
        if binding.percent < CAPPED_PCT {
            return None;
        }
        if self.kind() == Provider::Cursor
            && crate::snapshot::CursorPool::opus_refused(self, now)
            && crate::snapshot::CursorPool::auto_open(self, now)
        {
            return Some("Auto");
        }
        if binding.limit != BindingLimit::Fable {
            return Some("none");
        }
        let five_capped = self.kind().has_five_hour_window()
            && self.effective_five_hour(now).0.unwrap_or(0.0) >= CAPPED_PCT;
        let weekly_capped = self.effective_weekly(now).0.unwrap_or(0.0) >= CAPPED_PCT;
        Some(if five_capped || weekly_capped {
            "none"
        } else {
            "Opus / Sonnet"
        })
    }

    /// The cap text a capped resting row leads with.
    pub fn resting_cap_words(&self, now: AppleTime) -> Option<String> {
        if let Some(binding) = self.presentable_binding_quota(now) {
            let room = (100.0 - binding.percent).max(0.0).round() as i64;
            return Some(format!(
                "{}% room · {} capped",
                room,
                binding.label_for(self.kind())
            ));
        }
        let mut names: Vec<&str> = Vec::new();
        if self.kind().has_five_hour_window()
            && self.effective_five_hour(now).0.unwrap_or(0.0) >= CAPPED_PCT
        {
            names.push("5-hour");
        }
        if self.effective_weekly(now).0.unwrap_or(0.0) >= CAPPED_PCT {
            names.push("7-day");
        }
        if names.is_empty() {
            None
        } else {
            Some(format!("{} blocked", names.join(" + ")))
        }
    }

    /// The resting row's state text, shared by every surface.
    pub fn resting_state_text(&self, why: RestReason, now: AppleTime) -> String {
        let mut parts: Vec<String> = Vec::new();
        match why {
            RestReason::NeedsRetrust => return "needs your click · Re-trust in Tower".into(),
            RestReason::Capped(_) => {
                parts.push(self.resting_cap_words(now).unwrap_or_else(|| why.text()));
                if let Some(cause) = self.resting_cause() {
                    parts.push(cause.to_string());
                }
            }
            RestReason::MeteredCapped(_) => {
                parts.push(why.text());
                if let Some(cause) = self.resting_cause() {
                    parts.push(cause.to_string());
                }
            }
            RestReason::CappedAndStale(_, _) | RestReason::Stale(_) => {
                if let RestReason::CappedAndStale(_, _) = why {
                    if let Some(cap) = self.resting_cap_words(now) {
                        parts.push(cap);
                    }
                }
                if let Some(cause) = self.resting_cause() {
                    parts.push(cause.to_string());
                } else if parts.is_empty() {
                    return self
                        .captured_at
                        .map(|c| format!("unknown since {}", age_of(Some(c), now)))
                        .unwrap_or_else(|| "unknown".to_string());
                }
            }
            RestReason::NeverCaptured => {
                parts.push(
                    self.resting_cause()
                        .unwrap_or("not checked")
                        .to_string(),
                );
            }
        }
        if let Some(failed) = self.failed_poll_at() {
            parts.push(format!("last poll failed {}", age_of(Some(failed), now)));
            if let Some(c) = self.captured_at {
                parts.push(format!("captured {}", age_of(Some(c), now)));
            }
        } else if let Some(c) = self.captured_at {
            if self.resting_cause().is_some() && why != RestReason::NeverCaptured {
                parts.push(age_of(Some(c), now));
            }
        }
        parts.join(" · ")
    }
}

/// When this account actually becomes usable again.
///
/// The BINDING windows decide this, not the earliest one: when several windows are
/// capped, ALL of them have to clear, so the latest of those wins. When nothing is
/// capped any reset is progress, so the soonest is the honest answer.
pub fn reopening(a: &AccountSnapshot, now: AppleTime) -> Option<AppleTime> {
    let mut binding: Vec<AppleTime> = Vec::new();
    if a.kind().has_five_hour_window()
        && a.effective_five_hour(now).0.unwrap_or(0.0) >= CAPPED_PCT
    {
        if let Some(r) = a.five_hour_resets_at {
            if r > now {
                binding.push(r);
            }
        }
    }
    if a.effective_weekly(now).0.unwrap_or(0.0) >= CAPPED_PCT {
        if let Some(r) = a.weekly_resets_at {
            if r > now {
                binding.push(r);
            }
        }
    }
    if let Some(last) = binding.iter().copied().reduce(f64::max) {
        return Some(last);
    }
    [a.five_hour_resets_at, a.weekly_resets_at]
        .into_iter()
        .flatten()
        .filter(|r| *r > now)
        .reduce(f64::min)
}

/// The soonest reset among stored windows that still carry a nonzero percentage.
pub fn next_window_expiry(accounts: &[AccountSnapshot]) -> Option<AppleTime> {
    let mut soonest: Option<AppleTime> = None;
    let consider = |pct: Option<f64>, reset: Option<AppleTime>, soonest: &mut Option<AppleTime>| {
        if let (Some(p), Some(r)) = (pct, reset) {
            if p > 0.0 {
                *soonest = Some(soonest.map_or(r, |s: AppleTime| s.min(r)));
            }
        }
    };
    for account in accounts {
        consider(account.five_hour_pct, account.five_hour_resets_at, &mut soonest);
        consider(account.weekly_pct, account.weekly_resets_at, &mut soonest);
        for limit in &account.scoped {
            consider(limit.percent, limit.resets_at, &mut soonest);
        }
    }
    soonest
}

/// Split a roster into what you can act on and what you cannot.
pub fn partition(
    accounts: &[AccountSnapshot],
    rule: RestRule,
    now: AppleTime,
    pace: Option<&crate::pace::Burn>,
) -> (Vec<AccountSnapshot>, Vec<(AccountSnapshot, RestReason)>) {
    let mut active: Vec<AccountSnapshot> = Vec::new();
    let mut resting: Vec<(AccountSnapshot, RestReason)> = Vec::new();
    for a in accounts {
        // Display preferences must never promote unknown usage into the room list.
        if a.needs_retrust() {
            resting.push((a.clone(), RestReason::NeedsRetrust));
        } else if a.kind().is_rankable() && !a.is_recommendable(now) {
            let reason = match a.captured_at {
                Some(c) => RestReason::Stale((now - c).max(0.0)),
                None => RestReason::NeverCaptured,
            };
            resting.push((a.clone(), reason));
        } else if let Some(why) = a.resting_reason(rule, now) {
            resting.push((a.clone(), why));
        } else {
            active.push(a.clone());
        }
    }
    active.sort_by(|x, y| AccountSnapshot::ranked(x, y, now));
    // With a measured pace, live Claude seats are ordered by how long each would
    // last at it (seat size included), not by percent used.
    if let Some(burn) = pace {
        active = crate::pace::reorder(&active, burn, now);
    }
    // Actionable rows first: a stale account can be resolved right now by switching
    // into it, while a capped one can only be waited out. Within the capped group,
    // soonest to reopen leads.
    resting.sort_by(|(a, ar), (b, br)| {
        use std::cmp::Ordering;
        if ar.is_time_gated() != br.is_time_gated() {
            return if ar.is_time_gated() {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        if !ar.is_time_gated() {
            return AccountSnapshot::ranked(a, b, now);
        }
        let ra = reopening(a, now).unwrap_or(f64::INFINITY);
        let rb = reopening(b, now).unwrap_or(f64::INFINITY);
        ra.partial_cmp(&rb).unwrap_or(Ordering::Equal)
    });
    (active, resting)
}

/// What the top line of the panel should say.
#[derive(Debug, Clone, PartialEq)]
pub enum Advice {
    /// Already on the best account; `next` names the runner-up.
    Stay {
        nick: String,
        pct: Option<f64>,
        next: Option<String>,
    },
    /// Move to this account; the command is `/login` inside Claude Code.
    SwitchTo { nick: String, pct: Option<f64> },
    /// Which seat the CLI holds could not be established; the roomiest seat is named
    /// but nothing is claimed about staying.
    ActiveUnknown { nick: String, room_pct: Option<f64> },
    /// The active seat's reply carried no 5h window; the answer stays there and names
    /// the gap, with the best ready seat as `next`.
    ActiveFiveHourUnknown {
        nick: String,
        week_room_pct: Option<f64>,
        next: Option<String>,
    },
    AllResting { first: Option<AppleTime> },
}

impl Advice {
    /// The command that acts on this advice, or None when there is nothing to do.
    pub fn command(&self) -> Option<&'static str> {
        match self {
            Advice::SwitchTo { .. } | Advice::ActiveUnknown { .. } => Some("/login"),
            _ => None,
        }
    }
}

pub struct SwitchAway {
    pub active: AccountSnapshot,
    pub window: String,
    pub pct: f64,
    pub resets_at: Option<AppleTime>,
    pub target: Option<AccountSnapshot>,
}

/// The active Claude seat has crossed the switch mark. `target` is the roomiest other
/// Claude seat with a live reading that is strictly less used than the active one.
pub fn switch_away(
    active_email: &str,
    accounts: &[AccountSnapshot],
    threshold_pct: f64,
    rule: RestRule,
    now: AppleTime,
    pace: Option<&crate::pace::Burn>,
) -> Option<SwitchAway> {
    let active = accounts
        .iter()
        .find(|a| a.email == active_email && a.kind() == Provider::Claude)?
        .clone();
    let binding = active.live_binding_window(now)?;
    if binding.1 < threshold_pct {
        return None;
    }
    let (split_active, _) = partition(accounts, rule, now, pace);
    let target = split_active.into_iter().find(|s| {
        s.kind() == Provider::Claude
            && s.email != active_email
            && s.is_recommendable(now)
            && s.trusted_used_pct(now).unwrap_or(100.0) < binding.1
    });
    Some(SwitchAway {
        active,
        window: binding.0,
        pct: binding.1,
        resets_at: binding.2,
        target,
    })
}

/// A move is no improvement when the best seat is not less used than the active one.
/// A move is no improvement when the best seat would not last longer than the
/// active one at the measured pace; without a pace for both, when it is not
/// less used (today's rule).
pub fn no_better(
    best: &AccountSnapshot,
    best_used: f64,
    active: &AccountSnapshot,
    active_used: f64,
    pace: Option<&crate::pace::Burn>,
    now: AppleTime,
) -> bool {
    if let Some(burn) = pace {
        if let (Some(b), Some(a)) = (
            crate::pace::lasts_for(best, burn, now),
            crate::pace::lasts_for(active, burn, now),
        ) {
            return b <= a;
        }
    }
    best_used >= active_used
}

/// The panel's top line. `switch_profiles` is the set of emails that have a Chrome
/// profile for manual login; an empty set preserves offline behavior (all allowed).
pub fn advise(
    active_email: Option<&str>,
    accounts: &[AccountSnapshot],
    switch_profiles: &std::collections::HashSet<String>,
    switch_threshold_pct: f64,
    rule: RestRule,
    now: AppleTime,
    pace: Option<&crate::pace::Burn>,
) -> Advice {
    let (split_active, split_resting) = partition(accounts, rule, now, pace);

    let away = active_email.and_then(|e| switch_away(e, accounts, switch_threshold_pct, rule, now, pace));
    if let Some(away) = &away {
        if let Some(target) = &away.target {
            return Advice::SwitchTo {
                nick: target.nickname.clone(),
                pct: target.trusted_used_pct(now),
            };
        }
    }

    // The active seat's reply had no 5h window: it cannot rank, but it is where the
    // operator stands with a live weekly reading. Only while that week has room.
    if let Some(email) = active_email {
        if let Some(active) = accounts
            .iter()
            .find(|a| a.email == email && a.kind() == Provider::Claude)
        {
            if active.five_hour_unreported(now)
                && active.effective_weekly(now).0.unwrap_or(100.0) < CAPPED_PCT
            {
                let next = split_active.iter().find(|s| {
                    s.kind() == Provider::Claude && s.email != email && s.is_recommendable(now)
                });
                return Advice::ActiveFiveHourUnknown {
                    nick: active.nickname.clone(),
                    week_room_pct: active
                        .effective_weekly(now)
                        .0
                        .map(|p| (100.0 - p).max(0.0)),
                    next: next.map(|s| s.nickname.clone()),
                };
            }
        }
    }

    // Over the mark with a live reading, and no seat that is better: stay.
    if let Some(away) = &away {
        if away.target.is_none() && away.pct < CAPPED_PCT {
            return Advice::Stay {
                nick: away.active.nickname.clone(),
                pct: Some(away.pct),
                next: None,
            };
        }
    }

    // Claude only: this advises what to log in to next, and a Codex row is not a
    // candidate however much headroom it has.
    let profile_ok = |s: &&AccountSnapshot| {
        switch_profiles.is_empty() || switch_profiles.contains(&s.email)
    };
    let usable: Vec<&AccountSnapshot> = split_active
        .iter()
        .filter(|s| s.kind() == Provider::Claude && s.is_recommendable(now) && profile_ok(s))
        .collect();

    let Some(best) = usable.first().copied() else {
        let first = split_resting
            .iter()
            .filter(|(s, _)| s.kind() == Provider::Claude && s.is_recommendable(now))
            .filter_map(|(s, _)| reopening(s, now))
            .reduce(f64::min);
        return Advice::AllResting { first };
    };

    let Some(email) = active_email else {
        return Advice::ActiveUnknown {
            nick: best.nickname.clone(),
            room_pct: best.room_pct(now),
        };
    };

    if best.email != email {
        // A switch must be an IMPROVEMENT, not merely a move to the best switchable
        // account. Both sides must have current captures.
        if let Some(active) = accounts
            .iter()
            .find(|a| a.email == email && a.kind() == Provider::Claude)
        {
            if active.is_recommendable(now) {
                if let (Some(active_used), Some(best_used)) =
                    (active.used_pct(now), best.used_pct(now))
                {
                    if no_better(best, best_used, active, active_used, pace, now) {
                        return Advice::Stay {
                            nick: active.nickname.clone(),
                            pct: active.trusted_used_pct(now),
                            next: usable.first().map(|s| s.nickname.clone()),
                        };
                    }
                }
            }
        }
        return Advice::SwitchTo {
            nick: best.nickname.clone(),
            pct: best.trusted_used_pct(now),
        };
    }

    // Runner-up: another usable account if one exists, otherwise the resting account
    // that comes back soonest.
    let next = usable
        .get(1)
        .map(|s| s.nickname.clone())
        .or_else(|| {
            split_resting
                .iter()
                .find(|(s, _)| s.kind() == Provider::Claude && s.is_recommendable(now))
                .map(|(s, _)| s.nickname.clone())
        });
    Advice::Stay {
        nick: best.nickname.clone(),
        pct: best.trusted_used_pct(now),
        next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::AccountSnapshot;
    use std::collections::{HashMap, HashSet};

    const NOW: AppleTime = 1000.0;

    fn claude(nick: &str, five: Option<f64>, week: Option<f64>, age_secs: f64) -> AccountSnapshot {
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
            captured_at: Some(NOW - age_secs),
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

    #[test]
    fn partition_puts_capped_and_stale_to_rest() {
        let good = claude("good", Some(10.0), Some(20.0), 60.0);
        let capped = claude("capped", Some(99.0), Some(99.0), 60.0);
        let stale = claude("stale", Some(5.0), Some(5.0), 90_000.0);
        let (active, resting) = partition(&[capped.clone(), stale.clone(), good.clone()], RestRule::Either, NOW, None);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].nickname, "good");
        assert_eq!(resting.len(), 2);
        // actionable (stale) before time-gated (capped)
        assert_eq!(resting[0].0.nickname, "stale");
        assert_eq!(resting[1].0.nickname, "capped");
    }

    #[test]
    fn advise_stay_when_already_on_best() {
        let a = claude("alpha", Some(10.0), Some(20.0), 60.0);
        let b = claude("bravo", Some(50.0), Some(60.0), 60.0);
        let advice = advise(
            Some("alpha@example.com"),
            &[a, b],
            &HashSet::new(),
            SWITCH_THRESHOLD_DEFAULT_PCT,
            RestRule::Either,
            NOW,
            None,
        );
        match advice {
            Advice::Stay { nick, next, .. } => {
                assert_eq!(nick, "alpha");
                assert_eq!(next.as_deref(), Some("bravo"));
            }
            other => panic!("expected stay, got {other:?}"),
        }
    }

    #[test]
    fn advise_switch_when_active_crosses_mark() {
        let busy = claude("busy", Some(90.0), Some(85.0), 60.0);
        let free = claude("free", Some(10.0), Some(20.0), 60.0);
        let advice = advise(
            Some("busy@example.com"),
            &[busy, free],
            &HashSet::new(),
            SWITCH_THRESHOLD_DEFAULT_PCT,
            RestRule::Either,
            NOW,
            None,
        );
        match advice {
            Advice::SwitchTo { nick, .. } => assert_eq!(nick, "free"),
            other => panic!("expected switch, got {other:?}"),
        }
    }

    #[test]
    fn advise_never_recommends_moving_to_a_worse_seat() {
        // Active has no switch profile but is better; the only switchable seat is worse.
        let active = claude("active", Some(30.0), Some(30.0), 60.0);
        let worse = claude("worse", Some(60.0), Some(60.0), 60.0);
        let advice = advise(
            Some("active@example.com"),
            &[active, worse],
            &HashSet::new(),
            SWITCH_THRESHOLD_DEFAULT_PCT,
            RestRule::Either,
            NOW,
            None,
        );
        match advice {
            Advice::Stay { nick, .. } => assert_eq!(nick, "active"),
            other => panic!("expected stay, got {other:?}"),
        }
    }

    #[test]
    fn advise_all_resting_names_reopening() {
        let capped = claude("capped", Some(99.0), Some(99.0), 60.0);
        let advice = advise(
            None,
            std::slice::from_ref(&capped),
            &HashSet::new(),
            SWITCH_THRESHOLD_DEFAULT_PCT,
            RestRule::Either,
            NOW,
            None,
        );
        match advice {
            Advice::AllResting { first } => assert!(first.is_some()),
            other => panic!("expected all resting, got {other:?}"),
        }
    }

    #[test]
    fn reopening_uses_latest_of_capped_windows() {
        let mut r = claude("x", Some(96.0), Some(97.0), 60.0);
        r.five_hour_resets_at = Some(NOW + 1000.0);
        r.weekly_resets_at = Some(NOW + 5000.0);
        assert_eq!(reopening(&r, NOW), Some(NOW + 5000.0));
    }
}
