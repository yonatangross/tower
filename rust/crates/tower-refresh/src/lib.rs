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
