//! tower-refresh: the active-seat refresh engine.
//!
//! Reads the active Claude credential silently, verifies identity before usage
//! (a verified login survives a later usage failure), folds the reply and
//! saves the store atomically. Multi-seat retention renewal lands with the
//! keychain write path (#75); this covers the machine's active login, which is
//! the seat every session actually rides.

use tower_core::snapshot::apple_now;
use tower_core::AccountSnapshot;
use tower_keychain::{active_credential, credential_service, login_account_name};
use tower_store::Store;

pub struct RefreshReport {
    pub code: i32,
    pub lines: Vec<String>,
    /// The seat the cycle captured, when it succeeded.
    pub captured: Option<String>,
    /// The failure text when the cycle refused or the probe failed.
    pub error: Option<String>,
}

impl RefreshReport {
    fn ok(lines: Vec<String>, captured: Option<String>) -> Self {
        RefreshReport { code: 0, lines, captured, error: None }
    }
    fn err(lines: Vec<String>, error: String) -> Self {
        RefreshReport { code: 1, lines, captured: None, error: Some(error) }
    }
}

fn nickname_from(email: &str) -> String {
    let local = email.split('@').next().unwrap_or(email);
    local.chars().take(6).collect()
}

type UsageProbe = dyn Fn(&str) -> Result<(tower_providers::claude::UsageResponse, Vec<u8>), String>;

/// Injectable identity-then-usage sequence, mirroring fetchClaude: attribution
/// is verified before usage is folded. A cached or old local profile is a
/// useful hint for an expired token, never proof that an unexpired token
/// belongs to that account.
pub fn fetch_claude(
    access_token: &str,
    expires_at_unix: Option<f64>,
    profile: &dyn Fn(&str) -> Result<Option<String>, String>,
    usage: &UsageProbe,
    now_unix: f64,
) -> Result<(String, tower_providers::claude::UsageResponse), String> {
    let expired = expires_at_unix.map(|e| e <= now_unix).unwrap_or(true);
    if expired {
        return Err("needs login".to_string());
    }
    let email = profile(access_token)
        .map_err(|e| format!("profile fetch: {e}"))?
        .filter(|e| !e.is_empty())
        .ok_or_else(|| "profile fetch: could not verify Claude account identity".to_string())?;
    let still_valid = expires_at_unix.map(|e| e > now_unix).unwrap_or(false);
    if !still_valid {
        return Err("needs login".to_string());
    }
    let (usage, _raw) = usage(access_token).map_err(|e| format!("usage fetch: {e}"))?;
    Ok((email, usage))
}

/// The live refresh: keychain scan, probe, fold, save. Demo mode refuses:
/// TOWER_DEMO never networks, never reads the real keychain, and the invented
/// store needs no refresh.
pub fn refresh_active(store: &Store) -> RefreshReport {
    if store.dir.demo {
        return RefreshReport::err(
            vec!["refresh: demo mode never networks; the invented store is already current"
                .to_string()],
            "demo mode never networks".to_string(),
        );
    }

    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let service = credential_service(config_dir.as_deref());
    let Some(credential) = active_credential(&service, login_account_name().as_deref()) else {
        return RefreshReport::err(
            vec![format!(
                "refresh: no Claude credential for {service}; sign in with /login first"
            )],
            format!("no Claude credential for {service}"),
        );
    };

    let now_apple = apple_now();
    let now_unix = now_apple + tower_core::APPLE_EPOCH_OFFSET;

    let outcome = fetch_claude(
        &credential.access_token,
        credential.expires_at,
        &|token| tower_providers::claude::email(token),
        &|token| tower_providers::claude::usage(token),
        now_unix,
    );

    let mut outcome_accounts = match store.load() {
        Ok(o) => o.accounts,
        Err(e) => {
            return RefreshReport::err(
                vec![format!("refresh: cannot read the store: {e}")],
                format!("cannot read the store: {e}"),
            )
        }
    };

    match outcome {
        Ok((email, usage)) => {
            let key = email.clone();
            let mut snap = outcome_accounts.get(&key).cloned().unwrap_or_else(|| {
                let mut s = blank_snapshot(&email);
                s.nickname = nickname_from(&email);
                s
            });
            tower_providers::fold::apply_claude_usage(
                &mut snap,
                &usage,
                &credential.subscription_type,
                credential.rate_limit_tier.as_deref(),
                now_apple,
            );
            // Successful observations clear the needs-login status only for the
            // account fetched; every other roster row keeps its own state.
            outcome_accounts.insert(key.clone(), snap);
            match store.save(&outcome_accounts) {
                Ok(()) => RefreshReport::ok(
                    vec![format!("refresh: {key} captured")],
                    Some(key),
                ),
                Err(e) => RefreshReport::err(
                    vec![format!("refresh: the store would not save: {e}")],
                    format!("the store would not save: {e}"),
                ),
            }
        }
        Err(message) => {
            // A failed refresh still reconciles: the hint names whose row carries
            // the error, and the fold is never half-written.
            if let Some(hint) = credential.email_hint.as_deref().filter(|h| !h.is_empty()) {
                let mut snap = outcome_accounts.get(hint).cloned().unwrap_or_else(|| {
                    let mut s = blank_snapshot(hint);
                    s.nickname = nickname_from(hint);
                    s
                });
                snap.last_error = Some(message.clone());
                outcome_accounts.insert(hint.to_string(), snap);
                let _ = store.save(&outcome_accounts);
            }
            RefreshReport::err(
                vec![format!("refresh: {message}")],
                message,
            )
        }
    }
}

// MARK: OpenRouter cycle

/// Read the OpenRouter key from its configured source. A configured command is
/// the only source when set: an exported copy of an old key must never
/// override the manager after a rotation. Tower never persists the key itself.
pub fn openrouter_key() -> Option<String> {
    let command = tower_keychain::prefs::read_string_array("openRouterKeyCommand")
        .filter(|c| !c.is_empty());
    let raw = if let Some(cmd) = command {
        let (prog, args) = cmd.split_first()?;
        let out = std::process::Command::new(prog).args(args).output().ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    } else {
        std::env::var("OPENROUTER_API_KEY").ok()?.trim().to_string()
    };
    (!raw.is_empty()).then_some(raw)
}

/// The OpenRouter half of a refresh cycle. No configured key means the section
/// hides, never an error row. A refusal deletes the key-command cache file once
/// and reads again, so a rotated key is picked up; a second refusal is written
/// loud on the row, never as zero.
pub fn refresh_openrouter(store: &Store) -> RefreshReport {
    if store.dir.demo {
        return RefreshReport::err(
            vec!["openrouter: demo mode never networks".to_string()],
            "demo mode".to_string(),
        );
    }
    let Some(key) = openrouter_key() else {
        return RefreshReport::ok(vec!["openrouter: no key configured".to_string()], None);
    };
    let now_apple = apple_now();

    let mut result = tower_providers::openrouter::fetch(&key);
    if let Err(e) = &result {
        if tower_providers::openrouter::refused_code(e) == Some(401) {
            // A 401 with a cache file means the cached key may be stale: delete
            // it once and read again so a rotation is picked up. Without the
            // file a refusal is reported straight away.
            if let Some(path) = tower_keychain::prefs::read_string("openRouterKeyCacheFile") {
                let expanded = if let Some(rest) = path.strip_prefix("~/") {
                    std::env::var("HOME").map(|h| format!("{h}/{rest}")).unwrap_or(path.clone())
                } else {
                    path.clone()
                };
                let _ = std::fs::remove_file(expanded);
                if let Some(fresh) = openrouter_key() {
                    result = tower_providers::openrouter::fetch(&fresh);
                }
            }
        }
    }

    match result {
        Ok(budget) => {
            let mut accounts = match store.load() {
                Ok(o) => o.accounts,
                Err(e) => {
                    return RefreshReport::err(
                        vec![format!("openrouter: cannot read the store: {e}")],
                        format!("cannot read the store: {e}"),
                    )
                }
            };
            let key_name = format!(
                "openrouter:{}",
                tower_providers::openrouter::STORE_EMAIL
            );
            let mut snap = accounts.get(&key_name).cloned().unwrap_or_else(|| {
                let mut s = blank_snapshot(tower_providers::openrouter::STORE_EMAIL);
                s.provider = Some(tower_core::Provider::Openrouter);
                s.nickname = "openrouter".to_string();
                s
            });
            tower_providers::fold::apply_openrouter_budget(&mut snap, &budget, now_apple);
            snap.provider = Some(tower_core::Provider::Openrouter);
            accounts.insert(key_name.clone(), snap);
            match store.save(&accounts) {
                Ok(()) => RefreshReport::ok(
                    vec![format!("openrouter: {key_name} captured")],
                    Some(key_name),
                ),
                Err(e) => RefreshReport::err(
                    vec![format!("openrouter: the store would not save: {e}")],
                    format!("the store would not save: {e}"),
                ),
            }
        }
        Err(message) => {
            // Loud on the row: a refusal or a miss must never read as zero
            // spend or as absence.
            let key_name = format!(
                "openrouter:{}",
                tower_providers::openrouter::STORE_EMAIL
            );
            if let Ok(mut outcome) = store.load() {
                if let Some(mut snap) = outcome.accounts.get(&key_name).cloned() {
                    snap.last_error = Some(message.clone());
                    outcome.accounts.insert(key_name, snap);
                    let _ = store.save(&outcome.accounts);
                }
            }
            RefreshReport::err(vec![format!("openrouter: {message}")], message)
        }
    }
}

// MARK: Codex cycle

/// The Codex half of a refresh cycle. The CLI's attributed live answer is the
/// only writing path: session files are shared by every login on this machine
/// and do not say whose quota they hold, so without attribution the row keeps
/// its last reading and only the identity seeds. An owner that moved between
/// the bracket and the fold writes nothing at all.
pub fn refresh_codex(store: &Store) -> RefreshReport {
    if store.dir.demo {
        return RefreshReport::err(
            vec!["codex: demo mode reads nothing local".to_string()],
            "demo mode".to_string(),
        );
    }
    let home = std::env::var("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let Some(id) = tower_providers::codex::identity(&home) else {
        return RefreshReport::ok(vec!["codex: not signed in".to_string()], None);
    };
    let now_apple = apple_now();
    let live = tower_providers::codex::fetch(10, apple_now);

    let mut accounts = match store.load() {
        Ok(o) => o.accounts,
        Err(e) => {
            return RefreshReport::err(
                vec![format!("codex: cannot read the store: {e}")],
                format!("cannot read the store: {e}"),
            )
        }
    };
    let key = format!("codex:{}", id.email);

    // An owner that names another seat voids the answer: the numbers belong to
    // whoever the CLI answered for, and neither seat counts as read this cycle.
    let had_live = live.is_some();
    let usable = live.filter(|a| a.owner.eq_ignore_ascii_case(&id.email));

    let mut snap = accounts.get(&key).cloned().unwrap_or_else(|| {
        let mut s = blank_snapshot(&id.email);
        s.provider = Some(tower_core::Provider::Codex);
        s.nickname = nickname_from(&id.email);
        s
    });
    snap.provider = Some(tower_core::Provider::Codex);
    snap.plan = id.plan.clone();

    let captured = if let Some(answer) = &usable {
        tower_providers::fold::apply_codex_reading(&mut snap, &answer.reading, now_apple);
        // An exhaustion carries no plan_type, so fall back to the JWT's plan
        // rather than blanking a field the auth token already answered.
        if let Some(limits) = &answer.reading.limits {
            if let Some(plan) = &limits.plan_type {
                snap.plan = plan.clone();
            }
        }
        true
    } else {
        false
    };
    accounts.insert(key.clone(), snap);
    match store.save(&accounts) {
        Ok(()) => {
            if captured {
                RefreshReport::ok(vec![format!("codex: {key} captured")], Some(key))
            } else {
                let why = if had_live {
                    "owner mismatch; nothing written"
                } else {
                    "no live answer; identity seeded"
                };
                RefreshReport::ok(vec![format!("codex: {why}")], None)
            }
        }
        Err(e) => RefreshReport::err(
            vec![format!("codex: the store would not save: {e}")],
            format!("the store would not save: {e}"),
        ),
    }
}

// MARK: Cursor cycle

/// The label row the Cursor IDE publishes in its own state database. Tower
/// reads it for display only: since 2026-10-31 nothing read from the Cursor
/// app is ever sent to a network host, because its stored token is opaque and
/// refused by the dashboard route.
pub struct CursorLabel {
    pub email: String,
    pub plan: String,
}

/// Read cachedEmail and stripeMembershipType out of Cursor's state.vscdb with
/// the sqlite3 CLI (no linking, and the shell tool tolerates the locked-db
/// journal modes the editor leaves behind). Missing db, missing keys and a
/// missing CLI all read as None: the row falls back, never fails.
pub fn cursor_label(home: &std::path::Path) -> Option<CursorLabel> {
    let db = home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb");
    if !db.exists() {
        return None;
    }
    let read = |key: &str| -> Option<String> {
        let sql = format!(
            "SELECT value FROM ItemTable WHERE key='cursorAuth/{key}'"
        );
        let out = std::process::Command::new("/usr/bin/sqlite3")
            .arg("-readonly")
            .arg(&db)
            .arg(&sql)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!value.is_empty()).then_some(value)
    };
    let email = read("cachedEmail")?;
    let plan = read("stripeMembershipType").unwrap_or_else(|| "?".to_string());
    Some(CursorLabel { email, plan })
}

/// The Cursor half of a refresh cycle: Tower's own sign-in from the keychain,
/// renewed a week ahead of expiry, then the dashboard read folded into the
/// roster. Outcome vocabulary matches Swift exactly; a refusal is loud and
/// never looks like absence. NotConfigured (no sign-in, no Cursor install)
/// stays silent so the section can hide.
pub fn refresh_cursor(store: &Store) -> RefreshReport {
    if store.dir.demo {
        return RefreshReport::err(
            vec!["refresh: demo mode never networks".to_string()],
            "demo mode never networks".to_string(),
        );
    }
    let home = std::env::var("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let label = cursor_label(&home);
    let raw = tower_keychain::seats::read_owned_item(
        tower_providers::cursor::SIGNIN_SERVICE,
        tower_providers::cursor::SIGNIN_ACCOUNT,
    );
    let Some(raw) = raw else {
        // An item another signer wrote (the Swift app owns the sign-in until
        // the Rust build connects its own) reads as unreadable, never as
        // absent: writing connectNeeded over a working sign-in would send the
        // operator to reconnect a connection that is fine.
        if tower_keychain::seats::owned_item_exists(
            tower_providers::cursor::SIGNIN_SERVICE,
            tower_providers::cursor::SIGNIN_ACCOUNT,
        ) {
            return RefreshReport::ok(
                vec!["cursor: sign-in owned by another build; skipped".to_string()],
                None,
            );
        }
        if label.is_none() {
            return RefreshReport::ok(
                vec!["cursor: not configured".to_string()],
                None,
            );
        }
        return write_cursor_error(
            store,
            &label,
            tower_providers::cursor::CONNECT_REASON,
        );
    };
    let mut tokens: tower_providers::cursor::Tokens = match serde_json::from_slice(&raw) {
        Ok(t) => t,
        Err(_) => {
            return write_cursor_error(store, &label, tower_providers::cursor::CONNECT_REASON)
        }
    };

    let now_apple = apple_now();
    if tower_providers::cursor::needs_renewal(&tokens, now_apple) {
        match tower_providers::cursor::renew(&tokens.refresh_token) {
            tower_providers::cursor::Renewal::Renewed(fresh) => {
                if let Ok(data) = serde_json::to_vec(&fresh) {
                    let _ = tower_keychain::seats::write_seat(
                        tower_providers::cursor::SIGNIN_SERVICE,
                        tower_providers::cursor::SIGNIN_ACCOUNT,
                        "Tower Cursor sign-in",
                        &data,
                    );
                }
                tokens = fresh;
            }
            tower_providers::cursor::Renewal::LoggedOut => {
                let _ = tower_keychain::seats::remove_seat(
                    tower_providers::cursor::SIGNIN_SERVICE,
                    tower_providers::cursor::SIGNIN_ACCOUNT,
                    "Tower Cursor sign-in",
                );
                return write_cursor_error(store, &label, tower_providers::cursor::SIGNED_OUT_REASON);
            }
            tower_providers::cursor::Renewal::Failed => {
                // Keep the current token while it still works; once expired,
                // the only fix is a new sign-in.
                let expired = tower_providers::cursor::jwt_expiry(&tokens.access_token)
                    .map(|exp| exp <= now_apple)
                    .unwrap_or(true);
                if expired {
                    return write_cursor_error(
                        store,
                        &label,
                        tower_providers::cursor::SIGNED_OUT_REASON,
                    );
                }
            }
        }
    }

    let (email, plan) = match &label {
        Some(l) => (l.email.clone(), l.plan.clone()),
        None => ("cursor@tower.local".to_string(), "?".to_string()),
    };
    match tower_providers::cursor::fetch_bearer(&tokens.access_token, &email, &plan, now_apple) {
        tower_providers::cursor::Outcome::Ok(reading) => {
            let mut accounts = match store.load() {
                Ok(o) => o.accounts,
                Err(e) => {
                    return RefreshReport::err(
                        vec![format!("cursor: cannot read the store: {e}")],
                        format!("cannot read the store: {e}"),
                    )
                }
            };
            let key = format!("cursor:{email}");
            let mut snap = accounts.get(&key).cloned().unwrap_or_else(|| {
                let mut s = blank_snapshot(&email);
                s.provider = Some(tower_core::Provider::Cursor);
                s.nickname = nickname_from(&email);
                s
            });
            tower_providers::fold::apply_cursor_reading(&mut snap, &reading, now_apple);
            snap.provider = Some(tower_core::Provider::Cursor);
            accounts.insert(key.clone(), snap);
            match store.save(&accounts) {
                Ok(()) => RefreshReport::ok(vec![format!("cursor: {key} captured")], Some(key)),
                Err(e) => RefreshReport::err(
                    vec![format!("cursor: the store would not save: {e}")],
                    format!("the store would not save: {e}"),
                ),
            }
        }
        tower_providers::cursor::Outcome::ConnectNeeded(reason) => {
            write_cursor_error(store, &label, &reason)
        }
        tower_providers::cursor::Outcome::Rejected(code) => write_cursor_error(
            store,
            &label,
            &tower_providers::cursor::refused_own_reason(code),
        ),
        other => RefreshReport::err(
            vec![format!("cursor: usage unavailable ({other:?})")],
            "cursor usage unavailable".to_string(),
        ),
    }
}

/// Loud error write for the cursor row: the failure must never look like
/// absence or zero spend, so it is recorded on the row itself.
fn write_cursor_error(
    store: &Store,
    label: &Option<CursorLabel>,
    reason: &str,
) -> RefreshReport {
    let email = label
        .as_ref()
        .map(|l| l.email.clone())
        .unwrap_or_else(|| "cursor@tower.local".to_string());
    let key = format!("cursor:{email}");
    if let Ok(mut outcome) = store.load() {
        let mut snap = outcome.accounts.get(&key).cloned().unwrap_or_else(|| {
            let mut s = blank_snapshot(&email);
            s.provider = Some(tower_core::Provider::Cursor);
            s.nickname = nickname_from(&email);
            s
        });
        snap.last_error = Some(reason.to_string());
        snap.provider = Some(tower_core::Provider::Cursor);
        outcome.accounts.insert(key, snap);
        let _ = store.save(&outcome.accounts);
    }
    RefreshReport::err(vec![format!("cursor: {reason}")], reason.to_string())
}

fn blank_snapshot(email: &str) -> AccountSnapshot {
    AccountSnapshot {
        email: email.to_string(),
        nickname: String::new(),
        plan: "?".to_string(),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_providers::claude::{UsageResponse, UsageWindow};

    const NOW: f64 = 1_785_000_000.0;

    fn ok_profile(_: &str) -> Result<Option<String>, String> {
        Ok(Some("work@example.com".to_string()))
    }

    fn ok_usage(_: &str) -> Result<(UsageResponse, Vec<u8>), String> {
        Ok((
            UsageResponse {
                five_hour: Some(UsageWindow {
                    utilization: Some(12.0),
                    resets_at: None,
                }),
                seven_day: None,
                seven_day_opus: None,
                seven_day_sonnet: None,
                limits: None,
            },
            vec![],
        ))
    }

    #[test]
    fn identity_is_verified_before_usage() {
        let result = fetch_claude("tok", Some(NOW + 3600.0), &ok_profile, &ok_usage, NOW);
        let (email, usage) = result.expect("fetches");
        assert_eq!(email, "work@example.com");
        assert_eq!(usage.five_hour.unwrap().utilization, Some(12.0));
    }

    #[test]
    fn expired_token_never_networks() {
        let result = fetch_claude("tok", Some(NOW - 10.0), &ok_profile, &ok_usage, NOW);
        assert_eq!(result.unwrap_err(), "needs login");
    }

    #[test]
    fn missing_expiry_is_not_safe() {
        let result = fetch_claude("tok", None, &ok_profile, &ok_usage, NOW);
        assert_eq!(result.unwrap_err(), "needs login");
    }

    #[test]
    fn profile_failure_names_its_step() {
        let bad_profile = |_: &str| Err("HTTP 500".to_string());
        let result = fetch_claude("tok", Some(NOW + 3600.0), &bad_profile, &ok_usage, NOW);
        assert!(result.unwrap_err().starts_with("profile fetch:"));
    }

    #[test]
    fn usage_failure_preserves_attribution_context() {
        let bad_usage = |_: &str| Err("HTTP 500".to_string());
        let result = fetch_claude("tok", Some(NOW + 3600.0), &ok_profile, &bad_usage, NOW);
        assert!(result.unwrap_err().starts_with("usage fetch:"));
    }

    #[test]
    fn unverified_identity_is_a_failure_not_a_guess() {
        let no_email = |_: &str| Ok(None);
        let result = fetch_claude("tok", Some(NOW + 3600.0), &no_email, &ok_usage, NOW);
        assert!(result.unwrap_err().contains("could not verify"));
    }
}
