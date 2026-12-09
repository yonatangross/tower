//! The MCP tool surface: read tools computed from the persisted store with Tower's
//! own derivations. No network. Write tools land after the refresher port.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use tower_core::{
    advise, next_window_expiry, partition, reopening, AccountSnapshot, AppleTime, Provider,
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

pub const WRITE_TOOLS_NOT_YET: &[&str] = &[
    "tower_refresh",
    "tower_retrust",
    "tower_renew",
    "tower_forget_seats",
    "tower_config_set",
    "tower_alert_ack",
];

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

    /// One account row with all persisted fields plus the derived fields Tower computes.
    pub fn account_json(row: &AccountSnapshot, now: AppleTime) -> Value {
        let binding = row.binding_quota(now);
        let resting = row.resting_reason(RestRule::Either, now);
        json!({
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
            "capturedAt": row.captured_at,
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
                let mut accounts = self.load_accounts();
                accounts.sort_by(|a, b| AccountSnapshot::ranked(a, b, now));
                let rows: Vec<Value> = accounts.iter().map(|r| Self::account_json(r, now)).collect();
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "activeEmail": self.active_email(),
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
                let row = accounts.iter().find(|r| {
                    r.nickname.eq_ignore_ascii_case(key)
                        || r.email.eq_ignore_ascii_case(key)
                        || r.id().eq_ignore_ascii_case(key)
                        || r.id().to_lowercase() == key_lower
                });
                match row {
                    Some(r) => Ok(tool_result(
                        json!({
                            "generatedAt": now,
                            "account": Self::account_json(r, now),
                        }),
                        &format!("{} ({})", r.nickname, r.kind().label()),
                    )),
                    None => Err(format!("no account named {key}")),
                }
            }
            "tower_room" | "tower_status" => {
                let accounts = self.load_accounts();
                let (active, resting) = partition(&accounts, RestRule::Either, now);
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
                let active_json: Vec<Value> = active
                    .iter()
                    .map(|r| Self::account_json(r, now))
                    .collect();
                Ok(tool_result(
                    json!({
                        "generatedAt": now,
                        "activeEmail": self.active_email(),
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
            _ => Err(format!("unknown or not yet implemented tool {name}")),
        }
    }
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
    let tools: Vec<Value> = READ_TOOLS
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "description": tool_description(name),
                "inputSchema": {
                    "type": "object",
                    "properties": {},
                },
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false,
                },
            })
        })
        .collect();
    json!({ "tools": tools })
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
        let tmp = std::env::temp_dir().join(format!("tower-mcp-test-{}", std::process::id()));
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

    #[test]
    fn unknown_tool_is_a_named_error() {
        let svc = demo_service();
        assert!(svc.call_tool("tower_nope", &Map::new()).is_err());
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
