//! The MCP tool surface: read tools computed from the persisted store with Tower's
//! own derivations. No network. Write tools land after the refresher port.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use tower_core::{
    advise, next_window_expiry, partition, reopening, AccountSnapshot, AppleTime,
    RestRule, Trust, CAPPED_PCT, FRESHNESS_TTL, RESTING_STALE_TTL,
};
use tower_store::Store;

pub const SERVER_NAME: &str = "tower";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Protocol revisions: the modern revision first, the legacy handshake second.
pub const MODERN_VERSIONS: &[&str] = &["2026-07-28"];
pub const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const INSTRUCTIONS: &str = "Tower is the estate's account and quota instrument for Claude Code, Codex, Cursor and OpenRouter. Read tools return the persisted snapshot (no network) with Tower's own derivations: a window is live only when its capture is under 15 minutes old, a seat is recommendable only when every ranked window is live, 95 percent used is capped, and a stale row is an action (switch into it and refresh), not a wait. tower_refresh polls the providers the way tower status does. Writes are refused with a named error code when Tower's own preconditions fail. Resource tower://quota-cache is the mirror file the hooks read; subscribe to it for changes.";

pub struct Service {
    pub store: Store,
    pub now: fn() -> AppleTime,
}

/// The read tools implemented in this milestone. The full surface (docs/mcp-surface.md)
/// is the parity target; every tool listed here answers with Tower's real derivations.
pub const READ_TOOLS: &[&str] = &[
    "tower_status",
    "tower_accounts",
    "tower_account",
    "tower_room",
    "tower_advice",
    "tower_resets",
    "tower_alerts",
    "tower_freshness",
];

/// Write tools implemented in this milestone. tower_refresh covers the machine's
/// active login; multi-seat renewal and the keychain write path land with #75.
pub const WRITE_TOOLS: &[&str] = &[
    "tower_refresh",
    "tower_alert_ack",
    "tower_retrust",
    "tower_forget_seats",
    "tower_renew",
];

pub const WRITE_TOOLS_NOT_YET: &[&str] = &["tower_renew", "tower_config_set"];

/// Retrust may raise the Keychain dialog at most once per minute per server
/// process, so an agent cannot prompt the operator again and again. The CLI
/// verb and the panel button are not limited. Unix seconds of the last run.
static LAST_RETRUST_UNIX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const RETRUST_COOLDOWN_SECS: u64 = 60;

impl Service {
    fn now(&self) -> AppleTime {
        (self.now)()
    }

    fn load_accounts(&self) -> Vec<AccountSnapshot> {
        self.store
            .load()
            .map(|outcome| outcome.accounts.into_values().collect())
            .unwrap_or_default()
    }

    fn active_email(&self) -> Option<String> {
        self.store.load_active_seat().map(|s| s.email)
    }

    /// The floor's measured burn on the active seat, when pace samples exist.
    /// Fed into ranking and advice; absent means today's percent-used rule.
    fn floor_burn(&self, accounts: &[AccountSnapshot], now: AppleTime) -> Option<tower_core::pace::Burn> {
        let samples = self.store.pace_samples();
        if samples.is_empty() {
            return None;
        }
        let map: std::collections::HashMap<String, AccountSnapshot> = accounts
            .iter()
            .map(|a| (a.id(), a.clone()))
            .collect();
        tower_core::pace::floor_burn(self.active_email().as_deref(), &map, &samples, now)
    }

    /// One account row with all persisted fields plus the derived fields Tower computes.
    ///
    /// `id`, `isActive`, `binding`, `windows`, `resting` and `captureAgeSeconds` are
    /// the Swift app's names: the floor board reads them, and instants are ISO text
    /// there. The raw `...At` numbers beside them are this build's own older names.
    pub fn account_json(row: &AccountSnapshot, active_email: Option<&str>, now: AppleTime) -> Value {
        let binding = row.binding_quota(now);
        let resting = row.resting_reason(RestRule::Either, now);
        let is_active = row.kind() == tower_core::Provider::Claude
            && active_email.is_some_and(|e| e.eq_ignore_ascii_case(&row.email));
        json!({
            "id": row.id(),
            "isActive": is_active,
            "needsLogin": row.needs_login(),
            "captureAgeSeconds": row.captured_at.map(|t| (now - t).max(0.0)),
            "windows": windows_json(row, now),
            "binding": binding.as_ref().map(|b| json!({
                "limit": b.label_for(row.kind()),
                "percent": b.percent,
                "resetsAt": iso(b.resets_at),
                "didReset": b.did_reset,
                "usableFor": row.binding_usable_for(now),
            })),
            "resting": resting_json(row, now),
            "exhaustedScoped": row.exhausted_scoped(now),
            "notified": row.notified,
            "email": row.email,
            "nickname": row.nickname,
            "plan": row.plan,
            "tier": row.tier,
            "provider": row.kind().as_str(),
            "storeKey": row.id(),
            "fiveHourPct": row.five_hour_pct,
            "fiveHourResetsAt": row.five_hour_resets_at,
            "weeklyPct": row.weekly_pct,
            "weeklyResetsAt": row.weekly_resets_at,
            "capturedAt": iso(row.captured_at),
            "readAt": row.read_at,
            "lastError": row.last_error,
            "balanceUSD": row.balance_usd,
            "availablePct": row.available_pct,
            "creditBalance": row.credit_balance,
            "model": row.model,
            "crossing": row.crossing,
            "source": row.source,
            "scoped": row.scoped.iter().map(|s| json!({
                "label": s.label,
                "percent": s.percent,
                "resetsAt": s.resets_at,
                "reset": s.reset,
            })).collect::<Vec<_>>(),
            // Derived: trust and room, computed the way the app computes them.
            "trustFiveHour": trust_name(row.trust_five_hour(now)),
            "trustWeekly": trust_name(row.trust_weekly(now)),
            "worstTrust": trust_name(row.worst_trust(now)),
            "recommendable": row.is_recommendable(now),
            "usedPct": row.used_pct(now),
            "trustedUsedPct": row.trusted_used_pct(now),
            // Deprecated aliases, same numbers, shipped for one release of the rename.
            "headroomPct": row.used_pct(now),
            "trustedHeadroomPct": row.trusted_used_pct(now),
            "roomPct": row.room_pct(now),
            "overCap": row.is_over_cap(now),
            "restingReason": resting.map(|r| r.text()),
            "reopening": reopening(row, now),
            "bindingQuota": binding.as_ref().map(|b| json!({
                "limit": format!("{:?}", b.limit),
                "label": b.label_for(row.kind()),
                "percent": b.percent,
                "resetsAt": b.resets_at,
                "didReset": b.did_reset,
            })),
            "bindingUsableFor": row.binding_usable_for(now),
        })
    }

    pub fn call_tool(&self, name: &str, _args: &Map<String, Value>) -> Result<Value, String> {
        let now = self.now();
        match name {
            "tower_accounts" => {
                let active = self.active_email();
                let mut accounts = self.load_accounts();
                accounts.sort_by(|a, b| AccountSnapshot::ranked(a, b, now));
                let rows: Vec<Value> = accounts.iter().map(|r| Self::account_json(r, active.as_deref(), now)).collect();
                Ok(tool_result(
                    json!({
                        "generatedAt": iso(Some(now)),
                        "activeEmail": active,
                        "accounts": rows,
                    }),
                    &format!("{} account(s)", accounts.len()),
                ))
            }
            "tower_account" => {
                let key = _args
                    .get("account")
                    .or_else(|| _args.get("nickname"))
                    .or_else(|| _args.get("email"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if key.is_empty() {
                    return Err("account is required".to_string());
                }
                let accounts = self.load_accounts();
                let key_lower = key.to_lowercase();
                // Several providers can share one email and nickname; a bare
                // identifier means the Claude row (the unprefixed store key).
                let mut candidates: Vec<&AccountSnapshot> = accounts
                    .iter()
                    .filter(|r| {
                        r.nickname.eq_ignore_ascii_case(key)
                            || r.email.eq_ignore_ascii_case(key)
                            || r.id().eq_ignore_ascii_case(key)
                            || r.id().to_lowercase() == key_lower
                    })
                    .collect();
                candidates.sort_by_key(|r| if r.id().contains(':') { 1 } else { 0 });
                let row = candidates.first().copied();
                let active = self.active_email();
                match row {
                    Some(r) => Ok(tool_result(
                        json!({
                            "generatedAt": now,
                            "account": Self::account_json(r, active.as_deref(), now),
                        }),
                        &format!("{} ({})", r.nickname, r.kind().label()),
                    )),
                    None => Err(format!("no account named {key}")),
                }
            }
            "tower_room" | "tower_status" => {
                let accounts = self.load_accounts();
                let burn = self.floor_burn(&accounts, now);
                let (active, resting) = partition(&accounts, RestRule::Either, now, burn.as_ref());
                let mut lines: Vec<String> = Vec::new();
                for row in active.iter().filter(|r| r.kind().is_rankable()) {
                    lines.push(format!(
                        "{} {} room {}",
                        row.nickname,
                        row.kind().as_str(),
                        row.room_pct(now)
                            .map(|p| format!("{}%", p.round() as i64))
                            .unwrap_or_else(|| "?".to_string())
                    ));
                }
                let resting_json: Vec<Value> = resting
                    .iter()
                    .map(|(row, why)| {
                        json!({
                            "nickname": row.nickname,
                            "provider": row.kind().as_str(),
                            "reason": why.text(),
                            "stateText": row.resting_state_text(*why, now),
                            "reopening": reopening(row, now),
                        })
                    })
                    .collect();
                let active_email = self.active_email();
                let active_json: Vec<Value> = active
                    .iter()
                    .map(|r| Self::account_json(r, active_email.as_deref(), now))
                    .collect();
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "activeEmail": active_email,
                        "active": active_json,
                        "resting": resting_json,
                        "nextWindowExpiry": next_window_expiry(&accounts),
                    }),
                    &format!(
                        "{} active, {} resting",
                        active.len(),
                        resting.len()
                    ),
                ))
            }
            "tower_advice" => {
                let accounts = self.load_accounts();
                let advice = advise(
                    self.active_email().as_deref(),
                    &accounts,
                    &HashSet::new(),
                    tower_core::SWITCH_THRESHOLD_DEFAULT_PCT,
                    RestRule::Either,
                    now,
                    self.floor_burn(&accounts, now).as_ref(),
                );
                let (kind, detail) = match &advice {
                    tower_core::Advice::Stay { nick, pct, next } => (
                        "stay",
                        json!({"nick": nick, "pct": pct, "next": next}),
                    ),
                    tower_core::Advice::SwitchTo { nick, pct } => (
                        "switch",
                        json!({"nick": nick, "pct": pct}),
                    ),
                    tower_core::Advice::ActiveUnknown { nick, room_pct } => (
                        "activeUnknown",
                        json!({"nick": nick, "roomPct": room_pct}),
                    ),
                    tower_core::Advice::ActiveFiveHourUnknown {
                        nick,
                        week_room_pct,
                        next,
                    } => (
                        "activeFiveHourUnknown",
                        json!({"nick": nick, "weekRoomPct": week_room_pct, "next": next}),
                    ),
                    tower_core::Advice::AllResting { first } => {
                        ("allResting", json!({"first": first}))
                    }
                };
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "kind": kind,
                        "command": advice.command(),
                        "detail": detail,
                    }),
                    kind,
                ))
            }
            "tower_resets" => {
                let accounts = self.load_accounts();
                let rows: Vec<Value> = accounts
                    .iter()
                    .map(|r| {
                        json!({
                            "nickname": r.nickname,
                            "provider": r.kind().as_str(),
                            "fiveHourResetsAt": r.five_hour_resets_at,
                            "weeklyResetsAt": r.weekly_resets_at,
                            "scoped": r.scoped.iter().map(|s| json!({
                                "label": s.label, "resetsAt": s.resets_at,
                            })).collect::<Vec<_>>(),
                            "reopening": reopening(r, now),
                        })
                    })
                    .collect();
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "accounts": rows,
                        "nextWindowExpiry": next_window_expiry(&accounts),
                    }),
                    &format!("{} account(s)", accounts.len()),
                ))
            }
            "tower_alerts" => {
                let accounts = self.load_accounts();
                let rows: Vec<Value> = accounts
                    .iter()
                    .map(|r| {
                        let fh = AccountSnapshot::effective(
                            r.five_hour_pct,
                            r.five_hour_resets_at,
                            now,
                        )
                        .0;
                        let wk = AccountSnapshot::effective(
                            r.weekly_pct,
                            r.weekly_resets_at,
                            now,
                        )
                        .0;
                        let level = tower_core::rail_level(fh, wk);
                        json!({
                            "nickname": r.nickname,
                            "provider": r.kind().as_str(),
                            "crossing": r.crossing,
                            "computedLevel": level.label(),
                            "notified": r.notified,
                            "thresholds": tower_core::THRESHOLD_LEVELS,
                            "railMarks": {
                                "amber": tower_core::RAIL_AMBER_MARK,
                                "red": tower_core::RAIL_RED_MARK,
                            },
                        })
                    })
                    .collect();
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "levels": tower_core::THRESHOLD_LEVELS,
                        "accounts": rows,
                    }),
                    &format!("{} account(s)", accounts.len()),
                ))
            }
            "tower_freshness" => Ok(tool_result(
                json!({
                    "generatedAt": now,
                    "freshnessTTL": FRESHNESS_TTL,
                    "restingStaleTTL": RESTING_STALE_TTL,
                    "cappedPct": CAPPED_PCT,
                    "pollInterval": 300,
                    "openDebounce": 20,
                    "failureBackoff": 60,
                    "whyInactiveSeatsDrift": "one machine-global credential: only the active login can be polled, so inactive seats age until retained-seat refresh reads them",
                }),
                "freshness ttl 15m",
            )),
            "tower_refresh" => {
                if self.store.dir.demo {
                    return Err(
                        "NotPollable: demo mode never networks; the invented store is already current"
                            .to_string(),
                    );
                }
                let report = tower_refresh::refresh_active(&self.store);
                // An account argument narrower than the active login is refused:
                // only the machine-global credential is pollable until retained-seat
                // renewal lands with the keychain write path (#75).
                if let Some(acct) = _args.get("account").and_then(|v| v.as_str()) {
                    let matches = report
                        .captured
                        .as_deref()
                        .map(|key| key.eq_ignore_ascii_case(acct))
                        .unwrap_or(false);
                    if !matches {
                        if let Some(err) = &report.error {
                            return Err(format!("NotCaptured: {err}"));
                        }
                        return Err(format!(
                            "NotPollable: {acct} is not the machine's active login; only the active seat is pollable in this milestone"
                        ));
                    }
                }
                if report.code != 0 {
                    let err = report.error.unwrap_or_else(|| "refresh failed".to_string());
                    return Err(format!("NotCaptured: {err}"));
                }
                // The Cursor cycle rides the same tool: silent when
                // unconfigured, loud only on its own row.
                let cursor_report = tower_refresh::refresh_cursor(&self.store);
                let cursor_captured = cursor_report.captured.clone();
                let codex_report = tower_refresh::refresh_codex(&self.store);
                let codex_captured = codex_report.captured.clone();
                let openrouter_report = tower_refresh::refresh_openrouter(&self.store);
                let openrouter_captured = openrouter_report.captured.clone();
                let _ = tower_refresh::refresh_lanes(&self.store);
                let captured = report.captured.unwrap_or_default();
                // The alerts a poll would announce, computed on a copy: consuming
                // them here must never cost the app its notification.
                let mut alerts: Vec<Value> = Vec::new();
                if let Ok(outcome) = self.store.load() {
                    if let Some(row) = outcome.accounts.get(&captured) {
                        let mut copy = row.clone();
                        let now_unix = now + tower_core::APPLE_EPOCH_OFFSET;
                        for a in tower_core::evaluate_thresholds(&mut copy, now, now_unix) {
                            alerts.push(json!({
                                "nickname": a.nickname,
                                "window": a.window,
                                "pct": a.pct,
                            }));
                        }
                    }
                }
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "outcome": "captured",
                        "activeEmail": captured,
                        "keychainCalls": 1,
                        "alerts": alerts,
                        "cursor": cursor_captured,
                        "codex": codex_captured,
                        "openrouter": openrouter_captured,
                    }),
                    &format!("{captured} captured"),
                ))
            }
            "tower_alert_ack" => {
                let account_key = _args
                    .get("account")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let window = _args.get("window").and_then(|v| v.as_str()).unwrap_or("");
                let level = _args.get("level").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if !tower_core::THRESHOLD_LEVELS.contains(&level) {
                    return Err(format!(
                        "BadLevel: level must be one of {:?}",
                        tower_core::THRESHOLD_LEVELS
                    ));
                }
                let _lock = self.store.lock();
                let mut outcome = self
                    .store
                    .load()
                    .map_err(|e| format!("StoreError: {e}"))?;
                let key_lower = account_key.to_lowercase();
                // Several providers can share one email and nickname; a bare
                // identifier means the Claude row (the unprefixed store key),
                // matching how tower_account resolves the same ambiguity.
                let mut candidates: Vec<&String> = outcome
                    .accounts
                    .keys()
                    .filter(|k| {
                        let r = &outcome.accounts[*k];
                        r.nickname.eq_ignore_ascii_case(account_key)
                            || r.email.eq_ignore_ascii_case(account_key)
                            || k.to_lowercase() == key_lower
                    })
                    .collect();
                candidates.sort_by_key(|k| if k.contains(':') { 1 } else { 0 });
                let store_key = candidates.first().map(|k| (*k).clone());
                let Some(store_key) = store_key else {
                    return Err(format!("UnknownAccount: no account named {account_key}"));
                };
                let row = outcome.accounts.get_mut(&store_key).unwrap();
                let resets_at = match window {
                    "5h" => row.five_hour_resets_at,
                    w if w == row.kind().primary_window_label() => row.weekly_resets_at,
                    "Fable" => row
                        .scoped
                        .iter()
                        .find(|s| s.label == "Fable")
                        .and_then(|s| s.resets_at),
                    _ => {
                        return Err(format!(
                            "UnknownWindow: window must be 5h, {} or Fable",
                            row.kind().primary_window_label()
                        ))
                    }
                };
                let Some(resets_at) = resets_at else {
                    return Err(format!(
                        "NoResetTime: {store_key} {window} has no reset to key on"
                    ));
                };
                let resets_unix = tower_core::snapshot::apple_to_unix(resets_at);
                let k = tower_core::alerts::threshold_key(window, Some(resets_unix));
                row.notified.insert(k.clone(), level);
                self.store
                    .save(&outcome.accounts)
                    .map_err(|e| format!("StoreError: {e}"))?;
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "account": store_key,
                        "window": window,
                        "level": level,
                        "key": k,
                    }),
                    &format!("ack {window} {level}"),
                ))
            }
            "tower_retrust" => {
                if self.store.dir.demo {
                    return Err("RetrustRefused: a demo store may never show the dialog".to_string());
                }
                if !tower_keychain::seats::running_signed() {
                    return Err("RetrustRefused: keychain access requires a signed build".to_string());
                }
                use std::sync::atomic::Ordering;
                let now_unix = (now + tower_core::APPLE_EPOCH_OFFSET) as u64;
                let last = LAST_RETRUST_UNIX.load(Ordering::SeqCst);
                if last > 0 && now_unix.saturating_sub(last) < RETRUST_COOLDOWN_SECS {
                    return Err(format!(
                        "RetrustCooldown: retrust ran {}s ago; the panel button and tower retrust are not limited",
                        now_unix - last
                    ));
                }
                match tower_keychain::seats::read_seats(true) {
                    Ok(readout) => {
                        LAST_RETRUST_UNIX.store(now_unix, Ordering::SeqCst);
                        Ok(tool_result(
                            json!({
                                "generatedAt": now,
                                "readable": readout.records.len(),
                                "unreadable": readout.unreadable.len(),
                            }),
                            &format!(
                                "{} readable, {} unreadable",
                                readout.records.len(),
                                readout.unreadable.len()
                            ),
                        ))
                    }
                    Err(e) => Err(format!("KeychainRefused: {e}")),
                }
            }
            "tower_renew" => {
                if self.store.dir.demo {
                    return Err("NotRetained: a demo store owns no real seat items".to_string());
                }
                let email = _args
                    .get("email")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if email.is_empty() {
                    return Err("BadValue: tower_renew needs the seat email".to_string());
                }
                match tower_refresh::renew_seat_now(&self.store, &email) {
                    tower_refresh::RenewReport::Renewed(e) => Ok(tool_result(
                        json!({"generatedAt": now, "renewed": e}),
                        &format!("{e} renewed"),
                    )),
                    tower_refresh::RenewReport::Refused(name, detail) => {
                        Err(format!("{name}: {detail}"))
                    }
                }
            }
            "tower_forget_seats" => {
                if self.store.dir.demo {
                    return Err("KeychainRefused: a demo store owns no real seat items".to_string());
                }
                let readout = tower_keychain::seats::read_seats(false)
                    .map_err(|e| format!("KeychainRefused: {e}"))?;
                let mut failures: Vec<String> = Vec::new();
                let mut removed = 0usize;
                let mut coords: Vec<(String, String)> = readout
                    .records
                    .iter()
                    .map(|r| (r.service.clone(), r.account.clone()))
                    .collect();
                for u in &readout.unreadable {
                    coords.push((u.service.clone(), u.account.clone()));
                }
                coords.sort();
                coords.dedup();
                for (service, account) in coords {
                    match tower_keychain::seats::remove_seat(
                        &service,
                        &account,
                        tower_keychain::seats::OWNERSHIP_MARKER,
                    ) {
                        None => removed += 1,
                        Some(e) => failures.push(format!("{service}: {e}")),
                    }
                }
                if !failures.is_empty() {
                    return Err(format!("KeychainRefused: {}", failures.join("; ")));
                }
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "removed": removed,
                    }),
                    &format!("{removed} seat items deleted"),
                ))
            }
            _ => Err(format!("unknown or not yet implemented tool {name}")),
        }
    }
}

fn iso(at: Option<AppleTime>) -> Option<String> {
    at.map(tower_core::snapshot::iso_utc)
}

/// Why a row rests: capture trust first, then the cap, the order `partition` uses.
fn resting_json(row: &AccountSnapshot, now: AppleTime) -> Value {
    use tower_core::RestReason;
    let reason = if row.kind().is_rankable() && !row.is_recommendable(now) {
        Some(row.captured_at.map_or(RestReason::NeverCaptured, |t| RestReason::Stale((now - t).max(0.0))))
    } else {
        row.resting_reason(RestRule::Either, now)
    };
    let Some(reason) = reason else { return Value::Null };
    let kind = match reason {
        RestReason::Capped(_) => "capped",
        RestReason::MeteredCapped(_) => "meteredCapped",
        RestReason::Stale(_) => "stale",
        RestReason::CappedAndStale(_, _) => "cappedAndStale",
        RestReason::NeverCaptured => "neverCaptured",
    };
    json!({
        // A seconds-old reply that only lacked the 5h window is not stale.
        "reason": if kind == "stale" && row.five_hour_unreported(now) {
            "5h not reported".to_string()
        } else {
            reason.text()
        },
        "kind": kind,
        "timeGated": reason.is_time_gated(),
        "reopensAt": if reason.is_time_gated() { iso(reopening(row, now)) } else { None },
    })
}

/// Every window the row carries, under the provider's own names. A window the
/// provider did not report is listed as such; it never becomes a zero.
fn windows_json(row: &AccountSnapshot, now: AppleTime) -> Vec<Value> {
    let window = |name: &str, pct: Option<f64>, resets_at: Option<AppleTime>, trust: &str| {
        let (pct, did_reset) = AccountSnapshot::effective(pct, resets_at, now);
        json!({
            "name": name,
            "percentUsed": pct,
            "resetsAt": iso(resets_at),
            "didReset": did_reset,
            "trust": trust,
        })
    };
    let mut out = Vec::new();
    let kind = row.kind();
    if kind.has_five_hour_window() {
        let trust = if row.five_hour_unreported(now) {
            "notReported"
        } else {
            trust_name(row.trust_five_hour(now))
        };
        out.push(window("5h", row.five_hour_pct, row.five_hour_resets_at, trust));
    }
    // Cursor's pools and a lane's windows are its scoped rows already; money has none.
    if kind.is_rankable() && kind != tower_core::Provider::Cursor {
        out.push(window(
            kind.primary_window_label(),
            row.weekly_pct,
            row.weekly_resets_at,
            trust_name(row.trust_weekly(now)),
        ));
    }
    for s in &row.scoped {
        let trust = AccountSnapshot::trust(s.percent, s.resets_at, row.captured_at, now);
        out.push(window(&s.label, s.percent, s.resets_at, trust_name(trust)));
    }
    out
}

pub fn trust_name(t: Trust) -> &'static str {
    match t {
        Trust::Live => "live",
        Trust::Stale => "stale",
        Trust::Unknown => "unknown",
    }
}

/// Every tool result carries structuredContent plus a one-line text summary.
pub fn tool_result(structured: Value, summary: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": structured,
    })
}

/// The initialize handshake result, legacy era shape.
pub fn initialize_result(protocol_version: &str) -> Value {
    json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "completions": {},
            "logging": {},
            "prompts": { "listChanged": false },
            "resources": { "listChanged": true, "subscribe": true },
            "tools": { "listChanged": false },
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": SERVER_VERSION,
        },
        "instructions": INSTRUCTIONS,
    })
}

pub fn tools_list() -> Value {
    let mut tools: Vec<Value> = READ_TOOLS
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "description": tool_description(name),
                "inputSchema": tool_input_schema(name),
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false,
                },
            })
        })
        .collect();
    for name in WRITE_TOOLS {
        tools.push(json!({
            "name": name,
            "description": tool_description(name),
            "inputSchema": tool_input_schema(name),
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": *name == "tower_forget_seats",
                "idempotentHint": true,
                "openWorldHint": true,
            },
        }));
    }
    json!({ "tools": tools })
}

fn tool_input_schema(name: &str) -> Value {
    match name {
        "tower_refresh" => json!({
            "type": "object",
            "properties": {
                "account": {
                    "type": "string",
                    "description": "Restrict the cycle to one seat by email or nickname. Refused NotPollable when the seat is not the machine's active login.",
                },
            },
        }),
        "tower_alert_ack" => json!({
            "type": "object",
            "properties": {
                "account": {"type": "string", "description": "Email, nickname or store key."},
                "window": {"type": "string", "description": "5h, the provider's primary window label, or Fable."},
                "level": {"type": "number", "description": "One of 80, 95, 100."},
            },
            "required": ["account", "window", "level"],
        }),
        "tower_account" => json!({
            "type": "object",
            "properties": {
                "account": {"type": "string", "description": "Email, nickname or store key."},
            },
            "required": ["account"],
        }),
        "tower_renew" => json!({
            "type": "object",
            "properties": {
                "email": {"type": "string", "description": "The retained seat's email."},
            },
            "required": ["email"],
        }),
        _ => json!({"type": "object", "properties": {}}),
    }
}

fn tool_description(name: &str) -> &'static str {
    match name {
        "tower_status" => "The tower status picture from the persisted store, no network.",
        "tower_accounts" => "Every account row with all persisted fields plus derived trust, room and resting state.",
        "tower_account" => "One account by nickname, email or store key.",
        "tower_room" => "Ranked room over the rankable providers; money never competes for a seat.",
        "tower_advice" => "The panel's top line: stay, switch, active unknown or all resting.",
        "tower_resets" => "Every window's reset instant per account.",
        "tower_alerts" => "Threshold state per account and window: the levels, the notified bookkeeping, and the standing rail crossing.",
        "tower_freshness" => "Per-window trust model: the freshness TTL and why inactive seats drift.",
        "tower_refresh" => "One refresh cycle of the machine's active login: keychain read, probe, fold, atomic save. Refused with a named error when the preconditions fail.",
        "tower_alert_ack" => "Record a threshold level as already announced for one account window, so the app will not announce it again until the window resets.",
        "tower_retrust" => "One keychain read of the remembered Claude seats with the system dialog allowed; macOS asks Always Allow once per seat. Cooldown-limited per server process.",
        "tower_forget_seats" => "Delete every Tower-owned seat item from the keychain. Destructive and irreversible: seats must be retained again from a verified login.",
        "tower_renew" => "Renew one retained seat from its refresh token and store the new pair, exactly as the poll does. Refused with a named error outside the 30-minute lead, for the active login, or when retention is off.",
        _ => "Tower tool",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tower_store::SupportDir;

    /// The fixture store was written once, so its capture times age out of the 15
    /// minute freshness window. Tests shift every timestamp forward so the newest
    /// capture is two minutes old, preserving the fixture's relative structure.
    fn demo_service() -> Service {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/demo-store");
        // Unique per call: tests in one process run in parallel threads, and a
        // pid-only path lets one test wipe another's fixture mid-assertion.
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let tmp = std::env::temp_dir().join(format!(
            "tower-mcp-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let raw = std::fs::read_to_string(fixture.join("accounts.json")).unwrap();
        let mut doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let now = tower_core::snapshot::apple_now();
        // Find the newest capture across all rows.
        let mut newest = f64::NEG_INFINITY;
        for (_, row) in doc.as_object().unwrap().iter() {
            if let Some(c) = row.get("capturedAt").and_then(|v| v.as_f64()) {
                newest = newest.max(c);
            }
        }
        let shift = (now - 120.0) - newest;
        for (_, row) in doc.as_object_mut().unwrap().iter_mut() {
            let obj = row.as_object_mut().unwrap();
            for key in ["capturedAt", "readAt", "fiveHourResetsAt", "weeklyResetsAt"] {
                if let Some(v) = obj.get(key).and_then(|v| v.as_f64()) {
                    obj.insert(key.to_string(), serde_json::json!(v + shift));
                }
            }
            if let Some(scoped) = obj.get_mut("scoped").and_then(|s| s.as_array_mut()) {
                for limit in scoped {
                    if let Some(v) = limit.get("resetsAt").and_then(|v| v.as_f64()) {
                        limit.as_object_mut().unwrap().insert(
                            "resetsAt".to_string(),
                            serde_json::json!(v + shift),
                        );
                    }
                }
            }
        }
        std::fs::write(tmp.join("accounts.json"), serde_json::to_vec(&doc).unwrap()).unwrap();
        for extra in ["active-seat.json", "known-accounts.json"] {
            let src = fixture.join(extra);
            if src.exists() {
                std::fs::copy(&src, tmp.join(extra)).unwrap();
            }
        }
        Service {
            store: Store::new(SupportDir { root: tmp, demo: true }),
            now: tower_core::snapshot::apple_now,
        }
    }

    #[test]
    fn accounts_tool_lists_demo_rows() {
        let svc = demo_service();
        let result = svc.call_tool("tower_accounts", &Map::new()).unwrap();
        let accounts = result["structuredContent"]["accounts"].as_array().unwrap();
        assert!(accounts.len() >= 4, "demo store rows present");
        let work = accounts
            .iter()
            .find(|a| a["nickname"] == "work" && a["provider"] == "claude")
            .expect("work row");
        assert_eq!(work["fiveHourPct"], 22.0);
        assert_eq!(work["worstTrust"], "live");
    }

    fn kind_of(v: &Value) -> &'static str {
        match v {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    /// Every field of the Swift answer, by path, with the kinds it was seen as.
    fn shape(v: &Value, path: &str, out: &mut std::collections::BTreeMap<String, HashSet<&'static str>>) {
        match v {
            // Keyed by window and reset time, so its keys are data, not shape.
            Value::Object(map) if !path.ends_with(".notified") => {
                for (k, child) in map {
                    let path = format!("{path}.{k}");
                    out.entry(path.clone()).or_default().insert(kind_of(child));
                    shape(child, &path, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| shape(i, &format!("{path}[]"), out)),
            _ => {}
        }
    }

    /// The floor board was written against the Swift answer. A field that goes
    /// missing there reads as "no active seat" or an empty chip, with no error.
    #[test]
    fn accounts_tool_carries_every_field_of_the_swift_answer() {
        let golden: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/golden/call_tower_accounts.json"
        ))
        .unwrap();
        let golden = golden.pointer("/result/structuredContent").or(golden.get("structuredContent")).unwrap();
        let mut want = Default::default();
        shape(golden, "", &mut want);

        let svc = demo_service();
        // One capped seat, so the answer also shows what resting looks like.
        let mut rows = svc.store.load().unwrap().accounts;
        rows.get_mut("work@example.com").unwrap().weekly_pct = Some(97.0);
        svc.store.save(&rows).unwrap();
        let result = svc.call_tool("tower_accounts", &Map::new()).unwrap();
        let mut have = Default::default();
        shape(&result["structuredContent"], "", &mut have);

        for (path, kinds) in &want {
            let got = have.get(path).unwrap_or_else(|| panic!("{path} is missing"));
            let agree = got.iter().any(|k| *k == "null" || kinds.contains(k)) || kinds.contains("null");
            assert!(agree, "{path}: the Swift app answers {kinds:?}, this build {got:?}");
        }
    }

    #[test]
    fn the_board_finds_the_active_seat_and_its_binding_window() {
        let svc = demo_service();
        let result = svc.call_tool("tower_accounts", &Map::new()).unwrap();
        let rows = result["structuredContent"]["accounts"].as_array().unwrap().clone();
        let active: Vec<&Value> = rows.iter().filter(|r| r["isActive"] == true).collect();
        assert_eq!(active.len(), 1, "one email can hold several providers; only its Claude row is active");
        assert_eq!((&active[0]["provider"], &active[0]["nickname"]), (&json!("claude"), &json!("work")));
        assert!(active[0]["captureAgeSeconds"].as_f64().unwrap() >= 0.0);
        assert_eq!(active[0]["binding"]["limit"], "7d");
        assert!(active[0]["binding"]["resetsAt"].as_str().unwrap().ends_with('Z'));
        assert!(active[0]["roomPct"].is_number());
    }

    #[test]
    fn unknown_tool_is_a_named_error() {
        let svc = demo_service();
        assert!(svc.call_tool("tower_nope", &Map::new()).is_err());
    }

    #[test]
    fn alert_ack_writes_the_notified_key() {
        let svc = demo_service();
        let mut args = Map::new();
        args.insert("account".to_string(), json!("work"));
        args.insert("window".to_string(), json!("5h"));
        args.insert("level".to_string(), json!(80.0));
        let result = svc.call_tool("tower_alert_ack", &args).unwrap();
        let key = result["structuredContent"]["key"].as_str().unwrap().to_string();
        assert!(key.contains("5h"), "key names the window: {key}");
        // Persisted: a fresh load carries the bookkeeping.
        let outcome = svc.store.load().unwrap();
        let row = &outcome.accounts["work@example.com"];
        assert_eq!(row.notified.get(&key).copied(), Some(80.0));
    }

    #[test]
    fn alert_ack_refusals_are_named() {
        let svc = demo_service();
        let mut args = Map::new();
        args.insert("account".to_string(), json!("work"));
        args.insert("window".to_string(), json!("5h"));
        args.insert("level".to_string(), json!(42.0));
        let err = svc.call_tool("tower_alert_ack", &args).unwrap_err();
        assert!(err.starts_with("BadLevel"), "named refusal: {err}");

        args.insert("level".to_string(), json!(80.0));
        args.insert("account".to_string(), json!("nobody@example.com"));
        let err = svc.call_tool("tower_alert_ack", &args).unwrap_err();
        assert!(err.starts_with("UnknownAccount"), "named refusal: {err}");

        args.insert("account".to_string(), json!("work"));
        args.insert("window".to_string(), json!("fortnightly"));
        let err = svc.call_tool("tower_alert_ack", &args).unwrap_err();
        assert!(err.starts_with("UnknownWindow"), "named refusal: {err}");
    }

    #[test]
    fn refresh_refuses_demo_mode_with_a_named_error() {
        let svc = demo_service();
        let err = svc.call_tool("tower_refresh", &Map::new()).unwrap_err();
        assert!(err.starts_with("NotPollable"), "named refusal: {err}");
    }

    #[test]
    fn retrust_and_forget_refuse_demo_mode_with_named_errors() {
        let svc = demo_service();
        let err = svc.call_tool("tower_retrust", &Map::new()).unwrap_err();
        assert!(err.starts_with("RetrustRefused"), "named refusal: {err}");
        let err = svc.call_tool("tower_forget_seats", &Map::new()).unwrap_err();
        assert!(err.starts_with("KeychainRefused"), "named refusal: {err}");
    }

    #[test]
    fn write_tools_are_listed_as_writes() {
        let list = tools_list();
        let tools = list["tools"].as_array().unwrap();
        let refresh = tools.iter().find(|t| t["name"] == "tower_refresh").unwrap();
        assert_eq!(refresh["annotations"]["readOnlyHint"], false);
        let ack = tools.iter().find(|t| t["name"] == "tower_alert_ack").unwrap();
        assert_eq!(ack["annotations"]["readOnlyHint"], false);
        assert_eq!(
            ack["inputSchema"]["required"],
            json!(["account", "window", "level"])
        );
    }

    #[test]
    fn advice_is_computed_not_stored() {
        let svc = demo_service();
        let result = svc.call_tool("tower_advice", &Map::new()).unwrap();
        let kind = result["structuredContent"]["kind"].as_str().unwrap();
        assert!(
            ["stay", "switch", "activeUnknown", "allResting", "activeFiveHourUnknown"].contains(&kind),
            "unexpected advice kind {kind}"
        );
    }
}
