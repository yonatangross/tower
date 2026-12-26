//! tower-refresh: the active-seat refresh engine.
//!
//! Reads the active Claude credential silently, verifies identity before usage
//! (a verified login survives a later usage failure), folds the reply and
//! saves the store atomically. Multi-seat retention renewal lands with the
//! keychain write path (#75); this covers the machine's active login, which is
//! the seat every session actually rides.

pub mod idle;
pub mod roster;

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
    /// Fixed copy for the panel. Raw errors may contain account identifiers.
    pub warnings: Vec<&'static str>,
}

impl RefreshReport {
    fn ok(lines: Vec<String>, captured: Option<String>) -> Self {
        RefreshReport { code: 0, lines, captured, error: None, warnings: vec![] }
    }
    fn err(lines: Vec<String>, error: String) -> Self {
        RefreshReport { code: 1, lines, captured: None, error: Some(error), warnings: vec![] }
    }
}

fn nickname_from(email: &str) -> String {
    let local = email.split('@').next().unwrap_or(email);
    local.chars().take(6).collect()
}

type UsageProbe<'a> = dyn Fn(&str) -> Result<(tower_providers::claude::UsageResponse, Vec<u8>), String> + 'a;

/// Injectable identity-then-usage sequence, mirroring fetchClaude: attribution
/// is verified before usage is folded. A cached or old local profile is a
/// useful hint for an expired token, never proof that an unexpired token
/// belongs to that account.
pub fn fetch_claude(
    access_token: &str,
    expires_at_unix: Option<f64>,
    profile: &dyn Fn(&str) -> Result<Option<String>, String>,
    usage: &UsageProbe<'_>,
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

/// The multi-seat live refresh. The CLI credential walks first so the
/// verified active email is known before any retained seat is considered;
/// retained seats renew inside their lead or after a 401, renewed pairs are
/// persisted back into their keychain items, and a refused refresh token is
/// dropped so the loop stops presenting it. Falls back to nothing when no
/// CLI credential exists: a machine with no Claude Code login has no roster.
pub fn refresh_roster(store: &Store) -> RefreshReport {
    if store.dir.demo {
        return RefreshReport::err(
            vec!["refresh: demo mode never networks; the invented store is already current"
                .to_string()],
            "demo mode never networks".to_string(),
        );
    }

    // One process at a time from here to the last keychain write: a refresh
    // token works once, so two processes renewing the same seat would leave one
    // of them holding a dead token and sign the seat out.
    with_seat_lock(store, || roster_cycle(store))
        .unwrap_or_else(|e| RefreshReport::err(vec![format!("refresh: no seat read without it: {e}")], e))
}

/// Called only under the cross-process seat lock. A failed list must
/// preserve earlier refusals. Only explicit Re-trust may retry them.
fn scan_retained(store: &Store, interaction: bool) -> Result<tower_keychain::seats::SeatReadout, String> {
    let previous = if interaction { Default::default() } else { store.read_pauses()? };
    let mut paused = previous.clone();
    let result = tower_keychain::seats::scan_retained(interaction, &mut paused)?;
    if interaction || paused != previous {
        store.save_read_pauses(&paused)?;
    }
    Ok(result)
}

const PAUSED_LOGIN: &str = "Claude login needs your click. Press Re-trust all in Tower.";
const PARTIAL: &str = "Couldn’t check remembered accounts. Their last readings are shown.";
const PAUSE_SAVE: &str = "Couldn’t save the pause. It lasts only until Tower closes.";

impl RefreshReport {
    fn warn(&mut self, warning: &'static str) {
        self.warnings.push(warning);
        self.lines.push(warning.into());
    }
}

/// Login and Cursor reads run under the same seat lock as Re-trust.
/// A failed save still updates the process-local fallback in the store.
fn login_read<T>(
    store: &Store,
    read: impl FnOnce(&mut tower_keychain::LoginPauses) -> Result<Option<T>, tower_keychain::ReadFailure>,
) -> (Result<Option<T>, tower_keychain::ReadFailure>, bool) {
    let (old, readable) = store.login_pauses();
    let mut paused = old.clone();
    let result = read(&mut paused);
    let saved = if readable {
        paused == old || store.save_login_pauses(&paused).is_ok()
    } else {
        store.remember_login_pauses(&paused);
        false
    };
    (result, saved)
}

fn active_login(store: &Store, service: &str) -> (Option<tower_keychain::ClaudeCredential>, Option<&'static str>) {
    let (login, saved) = login_read(store, |paused| {
        active_credential(service, login_account_name().as_deref(), paused)
    });
    let warning = if !saved {
        Some(PAUSE_SAVE)
    } else {
        match login {
            Ok(_) => None,
            Err(tower_keychain::ReadFailure::Unavailable) => Some("Claude login unavailable. Check the Keychain."),
            Err(_) => Some(PAUSED_LOGIN),
        }
    };
    (login.ok().flatten(), warning)
}

fn roster_cycle(store: &Store) -> RefreshReport {
    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let service = credential_service(config_dir.as_deref());
    let mut credentials: Vec<roster::RosterCredential> = Vec::new();
    let (login, warning) = active_login(store, &service);
    if let Some(cred) = login {
        credentials.push(roster::RosterCredential {
            service: cred.service.clone(),
            access_token: cred.access_token.clone(),
            subscription_type: cred.subscription_type.clone(),
            rate_limit_tier: cred.rate_limit_tier.clone(),
            expires_at_unix: cred.expires_at,
            email_hint: cred.email_hint.clone(),
            refresh_token: cred.refresh_token.clone(),
            scopes: cred.scopes.clone(),
            is_cli: true,
        });
    }
    let mut report = refresh_retained(store, &service, credentials);
    if let Some(warning) = warning { report.warn(warning); }
    report
}

fn refresh_retained(
    store: &Store,
    service: &str,
    mut credentials: Vec<roster::RosterCredential>,
) -> RefreshReport {
    // A paused seat still participates in the fold, even if no credential
    // was readable. Otherwise the panel would only show an old timestamp.
    let mut seat_items: Vec<(String, String, Vec<u8>)> = Vec::new();
    let scan = scan_retained(store, false);
    let limited = scan.is_err();
    let mut unreadable_seats = Vec::new();
    if let Ok(readout) = scan {
        for record in readout.records {
            if let Some(cred) = roster::seat_in(&record) {
                credentials.push(cred);
                seat_items.push((record.service, record.account, record.data));
            }
        }
        unreadable_seats.extend(readout.unreadable.into_iter().map(|u| (u.service, u.account, u.status)));
    } else if credentials.is_empty() {
        let mut report = RefreshReport::err(vec![], PARTIAL.into());
        report.warn(PARTIAL);
        return report;
    }
    if credentials.is_empty() && unreadable_seats.is_empty() {
        return RefreshReport::err(
            vec![format!("refresh: no Claude credential for {service}; sign in with /login first")],
            format!("no Claude credential for {service}"),
        );
    }

    let now_apple = apple_now();
    let now_unix = now_apple + tower_core::APPLE_EPOCH_OFFSET;

    let fields = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let fetch = |cred: &roster::RosterCredential| -> roster::FetchResult {
        let outcome = fetch_claude(
            &cred.access_token,
            cred.expires_at_unix,
            &|token| tower_providers::claude::email(token),
            &|token| {
                let reply = tower_providers::claude::usage(token)?;
                fields.borrow_mut().extend(tower_providers::claude::unknown_usage_fields(&reply.1));
                Ok(reply)
            },
            now_unix,
        );
        match outcome {
            Ok((email, usage)) => Ok((email, usage)),
            Err(message) => {
                // "needs login" from the fetch layer means the server refused
                // the token: that is the expired marker earning one renewal.
                let expired = message == "needs login";
                Err(roster::FetchError { message, email: cred.email_hint.clone(), expired })
            }
        }
    };
    let renew = |cred: &roster::RosterCredential| -> roster::RenewReply {
        let seat = tower_providers::claude::RenewalSeat {
            service: cred.service.clone(),
            email_hint: cred.email_hint.clone(),
            access_token: cred.access_token.clone(),
            refresh_token: cred.refresh_token.clone(),
            scopes: cred.scopes.clone(),
            expires_at_unix: cred.expires_at_unix,
        };
        match tower_providers::claude::renew_seat(&seat, now_unix) {
            tower_providers::claude::RenewalOutcome::Renewed {
                access_token,
                refresh_token,
                scopes,
                expires_at_unix,
            } => roster::RenewReply::Renewed { access_token, refresh_token, scopes, expires_at_unix },
            tower_providers::claude::RenewalOutcome::Rejected(m) => roster::RenewReply::Rejected(m),
            tower_providers::claude::RenewalOutcome::Unavailable(m) => roster::RenewReply::Unavailable(m),
        }
    };

    let write = |svc: &str, acct: &str, bytes: &[u8]| {
        tower_keychain::seats::write_seat(svc, acct, tower_keychain::seats::OWNERSHIP_MARKER, bytes)
    };
    let save = |pair: &roster::RenewedPair| save_renewed(&seat_items, pair, &write);
    let observation = collect_cycle(store, &credentials, now_unix, &fetch, &renew, &save);
    if !observation.successes.is_empty() {
        // Local schema diagnostics only. Never send names to the quota mirror.
        let path = store.dir.root.join("claude-usage-fields.json");
        if let Ok(bytes) = serde_json::to_vec(&fields.into_inner()) {
            let _ = tower_store::atomic_write(&path, &bytes);
        }
    }
    finish_cycle(store, &observation, &seat_items, (!limited).then_some(&unreadable_seats), now_apple, &write)
}

/// Put a renewed pair into the seat's own item: None when it is there, else why
/// not. An item that no longer decodes is left alone, not rewritten wrong.
fn save_renewed(
    seat_items: &[(String, String, Vec<u8>)],
    pair: &roster::RenewedPair,
    write: SeatWrite<'_>,
) -> Option<String> {
    let Some((svc, acct, data)) = seat_items.iter().find(|(s, _, _)| *s == pair.service) else {
        return Some("the seat has no item".to_string());
    };
    match roster::encode_renewed_payload(data, pair) {
        Some(bytes) => write(svc, acct, &bytes),
        None => Some("the seat item did not re-encode".to_string()),
    }
}

/// The roster walk under this store's renewal hold.
fn collect_cycle(
    store: &Store,
    credentials: &[roster::RosterCredential],
    now_unix: f64,
    fetch: &dyn Fn(&roster::RosterCredential) -> roster::FetchResult,
    renew: &dyn Fn(&roster::RosterCredential) -> roster::RenewReply,
    save: &dyn Fn(&roster::RenewedPair) -> Option<String>,
) -> roster::Observation {
    // A hold that cannot be read holds every seat: guessing it empty could
    // spend a token the Swift app still relies on.
    let held = renewals_held(store).unwrap_or_else(|e| {
        eprintln!("tower: renewing nothing this cycle: {e}");
        credentials.iter().filter_map(|c| c.email_hint.clone()).collect()
    });
    roster::collect_holding(credentials, now_unix, fetch, renew, save, &held)
}

/// The seats this app may not renew now. A Re-trust that did not end can have left
/// any seat half done, so until one ends every seat counts as held.
fn renewals_held(store: &Store) -> Result<Vec<String>, String> {
    if store.retrust_unfinished()? {
        return Err("the last Re-trust did not end; run tower-rs retrust until it does".into());
    }
    store.held_renewals()
}

type SeatWrite<'a> = &'a dyn Fn(&str, &str, &[u8]) -> Option<String>;

/// Everything after the network: dropped tokens, the fold, the active seat
/// record and the save. Kept apart so a test can drive it with a fake keychain.
fn finish_cycle(
    store: &Store,
    observation: &roster::Observation,
    seat_items: &[(String, String, Vec<u8>)],
    unreadable_seats: Option<&[(String, String, i32)]>,
    now_apple: tower_core::AppleTime,
    write: SeatWrite<'_>,
) -> RefreshReport {

    // The server already spent the old refresh token, so a renewed pair that
    // did not save is a lost seat: the row says so instead of the next cycle
    // failing on a dead token with no reason given.
    let lost: Vec<(String, String)> = observation
        .unsaved
        .iter()
        .map(|(service, why)| {
            let account = seat_items.iter().find(|(s, _, _)| s == service).map(|(_, a, _)| a);
            (account.unwrap_or(service).clone(), why.clone())
        })
        .collect();
    // A refused refresh token is dropped, so the loop stops presenting it.
    for cred in &observation.rejected {
        if let Some((svc, acct, data)) = seat_items.iter().find(|(s, _, _)| *s == cred.service) {
            if let Some(bytes) = roster::encode_dropped_refresh(data) {
                // Best effort: a dead token left in place is refused again next cycle.
                let _unbroken = unbroken();
                let _ = write(svc, acct, &bytes);
            }
        }
    }

    let _lock = store.lock();
    let mut accounts = match store.load() {
        Ok(o) => o.accounts,
        Err(e) => {
            return RefreshReport::err(
                vec![format!("refresh: cannot read the store: {e}")],
                format!("cannot read the store: {e}"),
            )
        }
    };
    if unreadable_seats.is_some() {
        roster::apply(observation, &mut accounts, now_apple);
    } else {
        // A failed list says nothing about the other accounts.
        roster::apply_observed(observation, &mut accounts, now_apple);
    }
    let partial = unreadable_seats.is_none();
    let unreadable_seats = unreadable_seats.unwrap_or_default();
    // An item Tower can list but not read is not a bare needs login: the row
    // names the keychain item and the status so the operator knows the seat
    // exists. A success for the same email
    // this cycle wins.
    for (service, account, status) in unreadable_seats {
        if observation.successes.iter().any(|sc| sc.email.eq_ignore_ascii_case(account)) {
            continue;
        }
        let mut snap = accounts
            .get(account)
            .cloned()
            .unwrap_or_else(|| crate::blank_snapshot_pub(account));
        snap.last_error = Some(format!(
            "needs login: Keychain item {service} unreadable ({status}). Press Re-trust in Tower."
        ));
        accounts.insert(account.clone(), snap);
    }
    for (account, e) in &lost {
        let mut snap = accounts
            .get(account)
            .cloned()
            .unwrap_or_else(|| crate::blank_snapshot_pub(account));
        snap.last_error = Some(format!(
            "needs login: renewed, but the new token did not save ({e}); sign in to this seat again"
        ));
        accounts.insert(account.clone(), snap);
    }
    let captured = observation.verified_active_email.clone();
    record_active_seat(store, observation, now_apple);
    match store.save(&accounts) {
        Ok(()) => {
            let mut lines = Vec::new();
            if let Some(active) = &captured {
                lines.push(format!("refresh: {active} captured"));
            }
            lines.push(format!(
                "roster: {} captured, {} failed, {} expired, {} renewed",
                observation.successes.len(),
                observation.failures.len(),
                observation.expired.len(),
                observation.renewed.len(),
            ));
            if observation.successes.is_empty() && !unreadable_seats.is_empty() {
                return RefreshReport::err(lines, "Claude needs your click. Press Re-trust in Tower.".into());
            }
            if observation.successes.is_empty() && !observation.failures.is_empty() {
                let first = &observation.failures[0].message;
                return RefreshReport::err(lines, first.clone());
            }
            let mut report = RefreshReport::ok(lines, captured);
            if partial { report.warn(PARTIAL); }
            report
        }
        Err(e) => RefreshReport::err(
            vec![format!("refresh: the store would not save: {e}")],
            format!("the store would not save: {e}"),
        ),
    }
}

/// Write who is logged in, only from this cycle's own profile fetch of the CLI
/// credential. A failed fetch leaves the last record standing: it ages, and
/// nothing here guesses a new one.
fn record_active_seat(store: &Store, observation: &roster::Observation, now: tower_core::AppleTime) {
    let Some(active) = observation.successes.iter().find(|s| s.credential.is_cli) else {
        return;
    };
    let seat = tower_store::VerifiedActiveSeat::from_profile(
        &active.email,
        tower_keychain::sha256_hex(&active.credential.access_token),
        now,
    );
    if let Err(e) = store.save_active_seat(&seat) {
        eprintln!("tower: the active seat record did not write: {e}");
    }
}

/// Recheck the native row under the seat lock. Leave login pauses, migration
/// holds and snapshots alone. The next regular poll will pick up usage.
pub fn retrust_one(store: &Store, account: &str) -> Result<(), String> {
    with_seat_lock(store, || {
        let saved = store.load().map_err(|_| "Could not check the account list.")?;
        if !saved.accounts.get(account).is_some_and(|row| row.email == account && row.needs_retrust()) {
            return Err("This account changed. Refresh to check it again.".into());
        }
        let previous = store.read_pauses()?;
        let mut paused = previous.clone();
        tower_keychain::seats::retrust_one(account, &mut paused)?;
        store.save_read_pauses(&paused).inspect_err(|_| {
            // The store caches failed saves. Keep this process paused too
            // if a grant could not be recorded for the other processes.
            let _ = store.save_read_pauses(&previous);
        })
    })?
}

/// The operator's full re-trust, including Swift migration.
/// Seats it copies from the Swift app are held from renewal until
/// `tower-rs switch-final`, so the Swift app keeps a working token meanwhile.
pub fn retrust(store: &Store) -> Result<tower_keychain::seats::SeatReadout, String> {
    retrust_with(store, || {
        // A failed retained list must not prevent the user from retrying
        // the independent active login and Cursor item.
        store.save_login_pauses(&Default::default())?;
        scan_retained(store, true)
    }, tower_keychain::seats::copy_seat)
}

/// What a Re-trust still leaves for the person, by seat and by the step that
/// mends it, or None. Counting these as done is why it took several tries: the
/// button said nothing, and the next poll was refused again.
pub fn retrust_leftover(readout: &tower_keychain::seats::SeatReadout) -> Option<String> {
    use tower_keychain::seats::NotKeptWhy;
    let mut always_allow: Vec<&str> = readout.unreadable.iter().map(|u| u.account.as_str()).collect();
    let mut said = Vec::new();
    for seat in &readout.not_kept {
        match &seat.why {
            NotKeptWhy::StillRefused(_) => always_allow.push(&seat.account),
            NotKeptWhy::WriteRefused(e) => {
                said.push(format!("{} was read but not saved for the next read: {e}. Press re-trust again", seat.account))
            }
            NotKeptWhy::Gone => said.push(format!("{} is not in the keychain any more. Log in to that seat again", seat.account)),
            NotKeptWhy::Changed => {
                said.push(format!("{} changed while re-trust ran. Press re-trust again", seat.account))
            }
        }
    }
    if !always_allow.is_empty() {
        said.insert(0, format!(
            "macOS will not keep {} open for Tower. Press re-trust and choose Always Allow, not Allow",
            always_allow.join(", ")
        ));
    }
    (!said.is_empty()).then(|| said.join(". "))
}

/// Under the seat lock from the read to the last copy, so no poll sees a seat
/// half done. The hold is saved before any seat is copied: a copy never exists
/// without it, even after a crash between the two. A hold for a seat whose copy
/// then failed holds nothing that exists.
fn retrust_with(
    store: &Store,
    read: impl FnOnce() -> Result<tower_keychain::seats::SeatReadout, String>,
    copy: impl Fn(&tower_keychain::seats::SeatRecord) -> Option<String>,
) -> Result<tower_keychain::seats::SeatReadout, String> {
    with_seat_lock(store, || {
        store
            .set_retrust_unfinished(true)
            .map_err(|e| format!("a note that Re-trust began did not save ({e}), so no seat was copied"))?;
        let readout = retrust_locked(store, read, copy)?;
        store.set_retrust_unfinished(false).map(|()| readout)
    })?
}

/// `switch-final`: from now on this app renews the seats it copied. Only after a
/// Re-trust that copied every one: a copy that is missing or older would be all
/// that is left once the Swift app is gone.
pub fn finish_switch(store: &Store) -> Result<usize, String> {
    finish_with(store, || scan_retained(store, false))
}

fn finish_with(
    store: &Store,
    read: impl FnOnce() -> Result<tower_keychain::seats::SeatReadout, String>,
) -> Result<usize, String> {
    with_seat_lock(store, || {
        if store.retrust_unfinished()? {
            return Err("the last Re-trust did not copy every seat. Run tower-rs retrust until it says it did".into());
        }
        // Not only what Re-trust said at the time: the copies, as they are now.
        let held = store.held_renewals()?;
        if !held.is_empty() {
            let own = read()?.records;
            let here = |h: &&String| {
                own.iter().any(|r| r.account.eq_ignore_ascii_case(h) && roster::seat_in(r).is_some())
            };
            let missing = held.len() - held.iter().filter(here).count();
            if missing > 0 {
                return Err(format!(
                    "{missing} of {} copied seats are not here any more, or do not read. Run tower-rs retrust again",
                    held.len()
                ));
            }
        }
        store.release_renewals()
    })?
}

fn retrust_locked(
    store: &Store,
    read: impl FnOnce() -> Result<tower_keychain::seats::SeatReadout, String>,
    copy: impl Fn(&tower_keychain::seats::SeatRecord) -> Option<String>,
) -> Result<tower_keychain::seats::SeatReadout, String> {
    let readout = read()?;
    // An error from the copy step must not hide what the read already found.
    let leftover = retrust_leftover(&readout);
    copy_pending(store, readout, copy).map_err(|e| match leftover {
        Some(left) => format!("{e}. {left}"),
        None => e,
    })
}

fn copy_pending(
    store: &Store,
    mut readout: tower_keychain::seats::SeatReadout,
    copy: impl Fn(&tower_keychain::seats::SeatRecord) -> Option<String>,
) -> Result<tower_keychain::seats::SeatReadout, String> {
    let held = store.held_renewals().map_err(|e| format!("the renewal hold did not read ({e}), so no seat was copied"))?;
    let found = std::mem::take(&mut readout.pending);
    if let Some(why) = cannot_copy(&readout, &found, &held) {
        // The note that Re-trust began stays, and it holds every seat until one ends.
        return Err(format!(
            "{why}. No seat was copied, and this app renews no seat until a Re-trust ends. Keep using the Swift app"
        ));
    }
    let pending = seats_to_copy(found, &readout.records, &held);
    let accounts: Vec<String> = pending.iter().map(|p| p.account.clone()).collect();
    let _unbroken = unbroken();
    store
        .hold_renewals(&accounts)
        .map_err(|e| format!("the renewal hold did not save ({e}), so no seat was copied"))?;
    let wanted = pending.len();
    let mut failed = Vec::new();
    for seat in pending {
        match copy(&seat) {
            None => {
                readout.adopted.push(seat.account.clone());
                readout.not_kept.retain(|n| !n.account.eq_ignore_ascii_case(&seat.account));
                readout.records.retain(|r| !r.account.eq_ignore_ascii_case(&seat.account));
                readout.records.push(seat);
            }
            // The seat stays as it was: the Swift app's alone, or an older
            // copy here that the hold keeps from renewing.
            Some(e) => failed.push(e),
        }
    }
    if !failed.is_empty() {
        failed.sort();
        failed.dedup();
        return Err(format!("{} of {wanted} seats were not copied ({})", wanted - readout.adopted.len(), failed.join("; ")));
    }
    Ok(readout)
}

/// Why Re-trust must not copy anything, looked at before it copies the first seat.
/// Whatever cannot be told for sure is a reason: no case is worked around here.
fn cannot_copy(
    here: &tower_keychain::seats::SeatReadout,
    found: &[tower_keychain::seats::SeatRecord],
    held: &[String],
) -> Option<String> {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if !here.bundle_errors.is_empty() {
        return Some(format!("the Swift app's saved seats did not all read ({}), so no seat was copied", here.bundle_errors.join("; ")));
    }
    if found.iter().any(|p| roster::seat_in(p).is_none()) {
        return Some("one of the Swift app's saved seats is not the account it names, so no seat was copied".into());
    }
    let wrong = |r: &tower_keychain::seats::SeatRecord| {
        roster::seat_in(r).is_none() || found.iter().any(|p| same(&p.account, &r.account) && p.account != r.account)
    };
    if here.records.iter().any(wrong) {
        return Some("a seat item here is not exactly the account it names".into());
    }
    let is_held = |account: &str| held.iter().any(|h| same(h, account));
    if here.unreadable.iter().any(|u| is_held(&u.account) || found.iter().any(|p| same(&p.account, &u.account))) {
        return Some("a seat item here does not read, so the Swift app's version cannot replace it. If macOS asked, choose Allow next time".into());
    }
    // Two versions of any seat: nothing says which is live, and its expiry does not,
    // because the provider picks its length. No seat is an exception.
    let disagree = |p: &tower_keychain::seats::SeatRecord| found.iter().any(|o| same(&o.account, &p.account) && o.data != p.data);
    found.iter().any(disagree).then(|| "the Swift app has two saved versions of a seat that disagree".into())
}

/// Which of the Swift app's seats to copy, after `cannot_copy` found nothing. One this
/// app has no item for. One it has is replaced only while its renewal hold is on: a
/// held copy was never renewed here, so the Swift app's version is the live one.
fn seats_to_copy(
    found: Vec<tower_keychain::seats::SeatRecord>,
    own: &[tower_keychain::seats::SeatRecord],
    held: &[String],
) -> Vec<tower_keychain::seats::SeatRecord> {
    found
        .into_iter()
        .filter(|p| match own.iter().find(|r| r.account == p.account) {
            Some(local) => p.data != local.data && held.iter().any(|h| h.eq_ignore_ascii_case(&p.account)),
            None => true,
        })
        .collect()
}

/// Run seat work only while this process holds the seat lock, released when
/// the work returns. No lock, no work: every seat read, copy, renewal and
/// removal goes through here.
///
/// A demo store does no seat work at all: its panel has a Re-trust button, and
/// the seats are the real keychain's, while any hold it saved would sit in the
/// demo store where the real poll never looks.
fn with_seat_lock<T>(store: &Store, work: impl FnOnce() -> T) -> Result<T, String> {
    if store.dir.demo {
        return Err(DEMO_SEATS.to_string());
    }
    let _seats = store.lock_seats().map_err(|e| format!("no seat work without the seat lock: {e}"))?;
    Ok(work())
}

const DEMO_SEATS: &str = "a demo store does no seat work; the seats are the real keychain's";

use tower_keychain::seats::unbroken;

/// End this process, but not in the middle of a renewal, and let none begin.
/// This needs no lock file: what another process renews does not end with this
/// one, so nothing here can fail open.
pub fn exit_when_idle(code: i32) -> ! {
    let _unbroken = unbroken();
    std::process::exit(code)
}

/// Delete every Tower-owned seat item: the panel's Forget and the MCP tool.
/// Under the seat lock and from a fresh read, never the scan cache, so a seat
/// Re-trust copied a moment ago is removed too. Returns how many were removed.
pub fn forget_seats(store: &Store) -> Result<usize, String> {
    forget_with(store, || scan_retained(store, false), |service, account| {
        tower_keychain::seats::remove_seat(service, account, tower_keychain::seats::OWNERSHIP_MARKER)
    })
}

fn forget_with(
    store: &Store,
    read: impl FnOnce() -> Result<tower_keychain::seats::SeatReadout, String>,
    remove: impl Fn(&str, &str) -> Option<String>,
) -> Result<usize, String> {
    with_seat_lock(store, || {
        let readout = read()?;
        let mut coords: Vec<(String, String)> = readout
            .records
            .iter()
            .map(|r| (r.service.clone(), r.account.clone()))
            .chain(readout.unreadable.iter().map(|u| (u.service.clone(), u.account.clone())))
            .collect();
        coords.sort();
        coords.dedup();
        let _unbroken = unbroken();
        let failures: Vec<String> = coords
            .iter()
            .filter_map(|(service, account)| remove(service, account).map(|e| format!("{service}: {e}")))
            .collect();
        if !failures.is_empty() {
            return Err(failures.join("; "));
        }
        // With the seats gone nothing is held, and the next Re-trust starts anew.
        store.save_read_pauses(&Default::default())?;
        store.forget_renewals()?;
        Ok(coords.len())
    })?
}

/// One whole cycle, the one the app's poll runs: every provider the store
/// carries, then the standing warning flags. Each provider loads and saves for
/// itself, so one that fails costs its own row only. The Claude report comes
/// back because it alone says whether a login was read.
pub fn refresh_all(store: &Store) -> RefreshReport {
    let mut report = refresh_active(store);
    let _ = refresh_codex(store);
    let cursor = refresh_cursor(store);
    for warning in cursor.warnings { report.warn(warning); }
    let _ = refresh_openrouter(store);
    let _ = refresh_lanes(store);
    clear_passed_crossings(store);
    report
}

/// `crossing` says a window stands above its warning mark now. It is
/// recomputed for every row, resting ones too, or a flag would outlive the
/// window that raised it.
fn clear_passed_crossings(store: &Store) {
    if store.dir.demo {
        return;
    }
    let _lock = store.lock();
    let Ok(mut outcome) = store.load() else { return };
    let now = apple_now();
    for row in outcome.accounts.values_mut() {
        let _ = tower_core::evaluate_rail(row, now);
    }
    let _ = store.save(&outcome.accounts);
}

/// The agent lanes' half of a cycle: Devin and Antigravity rows, which the
/// station router and the floor board read from the mirror. A lane that gave
/// no dated reading loses its row, so an old number cannot outlive a failed
/// read; a lane whose CLI is not installed never had one.
pub fn refresh_lanes(store: &Store) -> RefreshReport {
    if store.dir.demo {
        return RefreshReport::err(
            vec!["lanes: demo mode reads nothing local".to_string()],
            "demo mode".to_string(),
        );
    }
    let home = std::env::var("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    // Read before the lock: the Antigravity CLI may take half a minute.
    let readings = [
        (tower_core::Provider::Devin, tower_providers::lanes::read_devin(&home)),
        (tower_core::Provider::Agy, tower_providers::lanes::read_agy(&home)),
    ];
    let _lock = store.lock();
    let mut accounts = match store.load() {
        Ok(o) => o.accounts,
        Err(e) => {
            return RefreshReport::err(
                vec![format!("lanes: cannot read the store: {e}")],
                format!("cannot read the store: {e}"),
            )
        }
    };
    let mut lines = Vec::new();
    for (lane, reading) in readings {
        lines.push(apply_lane(&mut accounts, lane, reading, apple_now()));
    }
    match store.save(&accounts) {
        Ok(()) => RefreshReport::ok(lines, None),
        Err(e) => RefreshReport::err(lines, format!("the store would not save: {e}")),
    }
}

fn apply_lane(
    accounts: &mut std::collections::HashMap<String, AccountSnapshot>,
    lane: tower_core::Provider,
    reading: Result<tower_providers::lanes::LaneQuota, String>,
    now: tower_core::AppleTime,
) -> String {
    let name = lane.as_str();
    let email = format!("{name}@local");
    let key = AccountSnapshot::store_key(&email, lane);
    match reading {
        Ok(quota) => {
            let mut snap = accounts.get(&key).cloned().unwrap_or_else(|| {
                let mut s = blank_snapshot(&email);
                s.nickname = name.to_string();
                s
            });
            snap.provider = Some(lane);
            tower_providers::lanes::apply(&quota, &mut snap, now);
            accounts.insert(key, snap);
            format!("{name}: captured")
        }
        Err(why) => {
            accounts.remove(&key);
            format!("{name}: {why}")
        }
    }
}

/// The live refresh walks the whole roster: the CLI credential first, then
/// every retained seat, renewing where due. See refresh_roster for the walk.
pub fn refresh_active(store: &Store) -> RefreshReport {
    refresh_roster(store)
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
            let _lock = store.lock();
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
            let _lock = store.lock();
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

    let _lock = store.lock();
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

/// Called under the seat lock, including the second read before renewal.
fn cursor_login(store: &Store) -> Result<Option<Vec<u8>>, &'static str> {
    use tower_keychain::{ffi::ERR_SEC_ITEM_NOT_FOUND, seats};
    use tower_providers::cursor::{SIGNIN_ACCOUNT, SIGNIN_SERVICE};
    if !seats::unlocked() { return Err("Cursor sign-in unavailable. Check the Keychain."); }
    let modified_at = match seats::owned_item_date(SIGNIN_SERVICE, SIGNIN_ACCOUNT) {
        Ok(date) => date,
        Err(ERR_SEC_ITEM_NOT_FOUND) => return Ok(None),
        Err(_) => return Err("Couldn’t check the Cursor sign-in."),
    };
    cursor_read_with(store, modified_at, seats::unlocked, || {
        seats::read_owned_item(SIGNIN_SERVICE, SIGNIN_ACCOUNT)
    })
}

fn cursor_read_with(
    store: &Store,
    modified_at: Option<f64>,
    unlocked: impl Fn() -> bool,
    payload: impl FnOnce() -> Result<Option<Vec<u8>>, i32>,
) -> Result<Option<Vec<u8>>, &'static str> {
    use tower_keychain::{ItemRef, ReadFailure};
    use tower_providers::cursor::{SIGNIN_ACCOUNT, SIGNIN_SERVICE};
    let item = ItemRef {
        service: SIGNIN_SERVICE.into(), account: SIGNIN_ACCOUNT.into(), modified_at,
    };
    let (read, saved) = login_read(store, |paused| {
        tower_keychain::guarded_read(&item, paused, unlocked, || payload().map_err(|_| ReadFailure::Refused))
    });
    if !saved && read.is_err() { return Err(PAUSE_SAVE); }
    read.map_err(|e| match e {
        ReadFailure::Unavailable => "Cursor sign-in unavailable. Check the Keychain.",
        _ => "Connect Cursor in Tower again.",
    })
}

fn cursor_login_error(store: &Store, label: &Option<CursorLabel>, reason: &'static str) -> RefreshReport {
    // A Swift-created item can stay unreadable to this build. Offer the
    // action on the Cursor row without repeating a warning on every poll.
    if tower_providers::cursor::needs_connect(Some(reason)) {
        return write_cursor_error(store, label, reason);
    }
    let mut report = RefreshReport::err(vec![], reason.into());
    report.warn(reason);
    report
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
    let raw = match with_seat_lock(store, || cursor_login(store)) {
        Ok(Ok(raw)) => raw,
        Ok(Err(reason)) => return cursor_login_error(store, &label, reason),
        Err(e) => return RefreshReport::err(vec![e.clone()], e),
    };
    let Some(raw) = raw else {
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
        use tower_providers::cursor::{SIGNIN_ACCOUNT, SIGNIN_SERVICE};
        let renewed = renew_cursor(
            store,
            tokens,
            now_apple,
            || cursor_login(store).ok().flatten(),
            tower_providers::cursor::renew,
            |data| tower_keychain::seats::write_seat(SIGNIN_SERVICE, SIGNIN_ACCOUNT, CURSOR_LABEL, data),
            || tower_keychain::seats::remove_seat(SIGNIN_SERVICE, SIGNIN_ACCOUNT, CURSOR_LABEL),
        );
        tokens = match renewed {
            Ok(t) => t,
            Err(reason) => return write_cursor_error(store, &label, &reason),
        };
    }

    let (email, plan) = match &label {
        Some(l) => (l.email.clone(), l.plan.clone()),
        None => ("cursor@tower.local".to_string(), "?".to_string()),
    };
    match tower_providers::cursor::fetch_bearer(&tokens.access_token, &email, &plan, now_apple) {
        tower_providers::cursor::Outcome::Ok(reading) => {
            let _lock = store.lock();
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

const CURSOR_LABEL: &str = "Tower Cursor sign-in";

/// Store a new Cursor sign-in, the same bytes the Swift app writes, so either app
/// reads the other's. Under the seat lock: a renewal of the old sign-in that is
/// under way would otherwise write over it, or delete it.
pub fn save_cursor_signin(store: &Store, tokens: &tower_providers::cursor_signin::Tokens) -> Result<(), String> {
    use tower_providers::cursor_signin::{KEYCHAIN_ACCOUNT, KEYCHAIN_SERVICE};
    let data = serde_json::to_vec(tokens).map_err(|e| e.to_string())?;
    with_seat_lock(store, || {
        let _unbroken = unbroken();
        match tower_keychain::seats::write_seat(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, CURSOR_LABEL, &data) {
            None => Ok(()),
            Some(why) => Err(why),
        }
    })?
}

/// Renew Tower's own Cursor sign-in under the same lock as the seats, or keep the
/// current one while it still works. Err is the reason for the row. The item is
/// read again under the lock: another process may have just renewed it, and the
/// old refresh token would end the sign-in. If that read fails, nothing is
/// renewed: the token in hand may be one another process has already replaced.
fn renew_cursor(
    store: &Store,
    current: tower_providers::cursor::Tokens,
    now: tower_core::AppleTime,
    read: impl Fn() -> Option<Vec<u8>>,
    renew: impl Fn(&str) -> tower_providers::cursor::Renewal,
    write: impl Fn(&[u8]) -> Option<String>,
    remove: impl Fn() -> Option<String>,
) -> Result<tower_providers::cursor::Tokens, String> {
    use tower_providers::cursor::{jwt_expiry, needs_renewal, Renewal, Tokens, SIGNED_OUT_REASON};
    const UNREAD: &str = "Cursor's sign-in did not read, so it was not renewed";
    let read = || read().and_then(|raw| serde_json::from_slice::<Tokens>(&raw).ok());
    let while_it_works = |tokens: Tokens, reason: String| {
        let expired = jwt_expiry(&tokens.access_token).map(|exp| exp <= now).unwrap_or(true);
        if expired { Err(reason) } else { Ok(tokens) }
    };
    let mut current = current;
    let locked = with_seat_lock(store, || {
        let _unbroken = unbroken();
        let Some(latest) = read() else { return Ok(Err(UNREAD)) };
        if !needs_renewal(&latest, now) {
            return Ok(Ok(latest));
        }
        current = latest;
        match renew(&current.refresh_token) {
            Renewal::Renewed(fresh) => {
                let failed = match serde_json::to_vec(&fresh) {
                    Ok(data) => write(&data),
                    Err(e) => Some(e.to_string()),
                };
                match failed {
                    None => Ok(Ok(fresh)),
                    Some(e) => Err(format!("Cursor's new sign-in did not save ({e}). Connect Cursor in Tower again.")),
                }
            }
            // Only the sign-in Cursor just ended goes. The Swift app does not
            // take this lock, so a new one may have been saved meanwhile.
            Renewal::LoggedOut => match read() {
                Some(now_there) if now_there.refresh_token != current.refresh_token => Ok(Ok(now_there)),
                Some(_) => {
                    let _ = remove();
                    Err(SIGNED_OUT_REASON.to_string())
                }
                None => Err(SIGNED_OUT_REASON.to_string()),
            },
            Renewal::Failed => Ok(Err(SIGNED_OUT_REASON)),
        }
    });
    match locked {
        Ok(Ok(Ok(tokens))) => Ok(tokens),
        Ok(Ok(Err(reason))) => while_it_works(current, reason.to_string()),
        Ok(Err(reason)) => Err(reason),
        Err(no_lock) => while_it_works(current, no_lock),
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
    let _lock = store.lock();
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

pub fn blank_snapshot_pub(email: &str) -> AccountSnapshot {
    blank_snapshot(email)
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
        free_resets: None,
    }
}

/// A manual renewal is done only when its new pair is in the keychain: the
/// server has already spent the old refresh token.
fn saved_renewal(
    email: &str,
    item: &[u8],
    pair: &roster::RenewedPair,
    write: &dyn Fn(&[u8]) -> Option<String>,
) -> RenewReport {
    let failed = match roster::encode_renewed_payload(item, pair) {
        Some(bytes) => write(&bytes),
        None => Some("the seat item did not re-encode".to_string()),
    };
    match failed {
        None => RenewReport::Renewed(email.to_string()),
        Some(e) => RenewReport::Refused(
            "NotSaved",
            format!("{email} renewed, but the new token did not save ({e}); sign in to this seat again"),
        ),
    }
}

/// A sign-in in Claude Code neither creates nor rewrites a seat item of this app.
const HOW_SEATS_COME: &str = "This app gets a seat only by copying it from the Swift app, with Re-trust";

/// The outcome of one operator-invoked renewal, named for the MCP refusal
/// table in docs/mcp-surface.md. Success carries the seat email.
pub enum RenewReport {
    Renewed(String),
    Refused(&'static str, String),
}

/// `tower_renew`: renew one retained seat from its refresh token and store
/// the new pair, exactly as the poll does. The refusal names are the spec's:
/// the tool never renews the login the CLI holds, fails closed when the
/// active identity cannot be verified, and declines outside the lead.
pub fn renew_seat_now(store: &Store, email: &str) -> RenewReport {
    with_seat_lock(store, || renew_seat_locked(store, email)).unwrap_or_else(|e| {
        RenewReport::Refused(if store.dir.demo { "DemoStore" } else { "SeatsLocked" }, e)
    })
}

fn renew_seat_locked(store: &Store, email: &str) -> RenewReport {
    if tower_keychain::prefs::read_bool("retainClaudeSeats") == Some(false) {
        return RenewReport::Refused(
            "RetentionOff",
            "retained seats are disabled; turn retention on in the panel first".to_string(),
        );
    }

    match renewals_held(store) {
        Ok(held) if !held.iter().any(|h| h.eq_ignore_ascii_case(email)) => {}
        Ok(_) => return RenewReport::Refused("RenewalHeld", roster::HELD_NOTE.to_string()),
        Err(e) => return RenewReport::Refused("RenewalHeld", format!("the renewal hold does not read, so nothing renews: {e}")),
    }

    // The verified active email comes only from the CLI credential's own
    // identity fetch. Anything less is a guess, and a guess here renews a
    // pair the live CLI may still be presenting.
    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let service = credential_service(config_dir.as_deref());
    let active_email = active_login(store, &service).0.and_then(|cred| {
        tower_providers::claude::email(&cred.access_token).ok().flatten()
    });
    let Some(active) = active_email else {
        return RenewReport::Refused(
            "ActiveUnknown",
            "Tower cannot verify which seat the CLI holds, so every retained seat may be it; renewal fails closed".to_string(),
        );
    };
    if active.eq_ignore_ascii_case(email) {
        return RenewReport::Refused(
            "ActiveSeat",
            format!("{email} is the login the CLI holds; Claude Code renews that pair itself"),
        );
    }

    let Ok(readout) = scan_retained(store, false) else {
        return RenewReport::Refused("KeychainRefused", "the seat scan was refused".to_string());
    };
    if readout.unreadable.iter().any(|u| u.account.eq_ignore_ascii_case(email)) {
        return RenewReport::Refused("KeychainRefused", "This account needs your click. Press Re-trust in Tower.".into());
    }
    let Some(record) = readout
        .records
        .iter()
        .find(|r| r.account.eq_ignore_ascii_case(email))
    else {
        return RenewReport::Refused(
            "NotRetained",
            format!("{email} has no seat item here. {HOW_SEATS_COME}"),
        );
    };
    let Some(cred) = roster::seat_in(record) else {
        return RenewReport::Refused(
            "NotRetained",
            format!("the seat item for {email} is not a seat of that account. {HOW_SEATS_COME}"),
        );
    };
    if cred.refresh_token.as_deref().unwrap_or("").is_empty() {
        return RenewReport::Refused(
            "NoRefreshToken",
            format!("the seat item for {email} carries no refresh token; it was written before renewal existed or the token was dropped after a refusal"),
        );
    }

    let now_unix = apple_now() + tower_core::APPLE_EPOCH_OFFSET;
    let seat = tower_providers::claude::RenewalSeat {
        service: cred.service.clone(),
        email_hint: cred.email_hint.clone(),
        access_token: cred.access_token.clone(),
        refresh_token: cred.refresh_token.clone(),
        scopes: cred.scopes.clone(),
        expires_at_unix: cred.expires_at_unix,
    };
    let decision = tower_providers::claude::renewal_decision(&seat, Some(&active), now_unix);
    use tower_providers::claude::RenewalDecision as D;
    match decision {
        D::Due => {}
        D::ActiveSeat => {
            return RenewReport::Refused(
                "ActiveSeat",
                format!("{email} is the login the CLI holds; Claude Code renews that pair itself"),
            )
        }
        D::NotRetained | D::NoRefreshToken | D::PossiblyActive => {
            return RenewReport::Refused(
                "ActiveUnknown",
                "the renewal decision failed closed; see the poll's own reasoning".to_string(),
            )
        }
        D::Fresh => {
            return RenewReport::Refused(
                "NotDue",
                format!("{email} is outside the 30-minute renewal lead; the poll renews it when due"),
            )
        }
    }

    let _unbroken = unbroken();
    match tower_providers::claude::renew_seat(&seat, now_unix) {
        tower_providers::claude::RenewalOutcome::Renewed {
            access_token,
            refresh_token,
            scopes,
            expires_at_unix,
        } => {
            let pair = roster::RenewedPair {
                service: cred.service.clone(),
                email_hint: cred.email_hint.clone(),
                previous_access_token: cred.access_token.clone(),
                new_access_token: access_token,
                new_refresh_token: refresh_token,
                new_scopes: scopes,
                expires_at_unix,
                subscription_type: cred.subscription_type.clone(),
                rate_limit_tier: cred.rate_limit_tier.clone(),
            };
            saved_renewal(email, &record.data, &pair, &|bytes| {
                tower_keychain::seats::write_seat(
                    &record.service,
                    &record.account,
                    tower_keychain::seats::OWNERSHIP_MARKER,
                    bytes,
                )
            })
        }
        tower_providers::claude::RenewalOutcome::Rejected(message) => {
            // A refused refresh token is dead: drop it so the poll stops
            // presenting it, exactly as the roster walk does.
            if let Some(bytes) = roster::encode_dropped_refresh(&record.data) {
                let _ = tower_keychain::seats::write_seat(
                    &record.service,
                    &record.account,
                    tower_keychain::seats::OWNERSHIP_MARKER,
                    &bytes,
                );
            }
            RenewReport::Refused("Rejected", format!("the refresh token was refused: {message}"))
        }
        tower_providers::claude::RenewalOutcome::Unavailable(message) => {
            RenewReport::Refused("Unavailable", message)
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use tower_keychain::seats::SeatOs as _;
    use tower_providers::claude::{UsageResponse, UsageWindow};

    /// A real (not demo) store in a scratch directory, with no mirror. Only
    /// the injectable steps run against it: nothing here reaches a keychain.
    fn scratch_store(name: &str) -> Store {
        let root = std::env::temp_dir().join(format!("tower-refresh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Store::new(tower_store::SupportDir { root, demo: false })
    }

    fn demo_store(name: &str) -> Store {
        let store = scratch_store(name);
        Store::new(tower_store::SupportDir { demo: true, ..store.dir })
    }

    fn seat_payload(email: &str) -> Vec<u8> {
        let mut dict = plist::Dictionary::new();
        dict.insert("email".into(), email.into());
        dict.insert("accessToken".into(), "old-access".into());
        dict.insert("refreshToken".into(), "old-refresh".into());
        dict.insert("subscriptionType".into(), "max".into());
        let mut out = Vec::new();
        plist::Value::Dictionary(dict).to_writer_binary(&mut out).unwrap();
        out
    }

    fn observation(cli: &str, renewed_seat: Option<&str>) -> roster::Observation {
        let cred = |email: &str, is_cli: bool| roster::RosterCredential {
            service: format!("svc-{email}"),
            access_token: format!("token-{email}"),
            subscription_type: "max".into(),
            rate_limit_tier: None,
            expires_at_unix: Some(f64::MAX),
            email_hint: Some(email.into()),
            refresh_token: None,
            scopes: vec![],
            is_cli,
        };
        let (usage, _) = ok_usage("").unwrap();
        roster::Observation {
            successes: vec![roster::Success { credential: cred(cli, true), email: cli.into(), usage }],
            failures: vec![],
            expired: vec![],
            active_email: Some(cli.into()),
            verified_active_email: Some(cli.into()),
            renewal_failures: vec![],
            unsaved: vec![],
            renewed: renewed_seat
                .map(|e| roster::RenewedPair {
                    service: format!("svc-{e}"),
                    email_hint: Some(e.into()),
                    previous_access_token: "old-access".into(),
                    new_access_token: "new-access".into(),
                    new_refresh_token: "new-refresh".into(),
                    new_scopes: vec![],
                    expires_at_unix: NOW + 28_800.0,
                    subscription_type: "max".into(),
                    rate_limit_tier: None,
                })
                .into_iter()
                .collect(),
            rejected: vec![],
        }
    }

    #[test]
    fn retrust_names_the_seats_it_did_not_keep_and_what_mends_each() {
        use tower_keychain::seats::{NotKept, NotKeptWhy};
        let mut readout = pending("done@example.com");
        assert_eq!(retrust_leftover(&readout), None);
        readout.unreadable = vec![tower_keychain::seats::UnreadableSeat {
            service: tower_keychain::seats::seat_service("denied@example.com"),
            account: "denied@example.com".into(),
            status: -25293,
        }];
        let seat = |account: &str, why| NotKept { account: account.into(), why };
        readout.not_kept = vec![
            seat("once@example.com", NotKeptWhy::StillRefused(-25293)),
            seat("full@example.com", NotKeptWhy::WriteRefused("keychain write failed (-61)".into())),
            seat("gone@example.com", NotKeptWhy::Gone),
            seat("other@example.com", NotKeptWhy::Changed),
        ];
        let said = retrust_leftover(&readout).unwrap();
        assert!(said.contains("denied@example.com, once@example.com open") && said.contains("Always Allow"), "{said}");
        assert!(said.contains("full@example.com was read but not saved") && said.contains("(-61)"), "{said}");
        assert!(said.contains("gone@example.com is not in the keychain") && said.contains("Log in"), "{said}");

        assert!(said.contains("other@example.com changed while re-trust ran"), "{said}");

        // A seat the Swift app's copy puts back is not missing any more.
        let store = scratch_store("retrust-restored");
        let mut lost = pending("gone@example.com");
        lost.not_kept = vec![seat("gone@example.com", NotKeptWhy::Gone)];
        let after = retrust_with(&store, || Ok(lost), |_| None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(after.adopted, ["gone@example.com"]);
        assert_eq!(retrust_leftover(&after), None);

        // A copy step that fails says both.
        let store = scratch_store("retrust-leftover");
        let err = retrust_with(&store, || Ok(readout.clone()), |_| Some("no room".into())).err().unwrap();
        assert!(err.contains("no room") && err.contains("gone@example.com"), "{err}");
    }

    fn pending(account: &str) -> tower_keychain::seats::SeatReadout {
        tower_keychain::seats::SeatReadout {
            records: vec![],
            unreadable: vec![],
            not_kept: vec![],
            adopted: vec![],
            bundle_errors: vec![],
            pending: vec![tower_keychain::seats::SeatRecord {
                service: tower_keychain::seats::seat_service(account),
                account: account.into(),
                label: tower_keychain::seats::OWNERSHIP_MARKER.into(),
                data: seat_payload(account),
            }],
        }
    }

    #[test]
    fn seats_copied_on_retrust_are_held_before_they_exist() {
        let store = scratch_store("retrust");
        let readout = retrust_with(&store, || Ok(pending("copied@example.com")), |seat| {
            // The copy may only happen once the hold is on disk.
            assert_eq!(store.held_renewals().unwrap(), vec![seat.account.clone()]);
            None
        })
        .unwrap();
        assert_eq!(readout.adopted, vec!["copied@example.com"]);
        assert!(matches!(renew_seat_now(&store, "copied@example.com"), RenewReport::Refused("RenewalHeld", _)));
    }

    #[test]
    fn a_hold_that_does_not_save_copies_nothing() {
        let store = scratch_store("retrust-broken");
        std::fs::write(store.dir.root.join(tower_store::RENEWAL_HELD_FILE), b"{not json").unwrap();
        let err = retrust_with(&store, || Ok(pending("copied@example.com")), |_| panic!("copied without a hold"))
            .err()
            .expect("re-trust fails");
        assert!(err.contains("no seat was copied"), "{err}");
    }

    #[test]
    fn the_poll_honors_the_hold_file() {
        let store = scratch_store("poll-hold");
        store.hold_renewals(&["seat@example.com".into()]).unwrap();
        let seat = roster::RosterCredential {
            // Only an item Tower owns is ever renewed.
            service: tower_keychain::seats::seat_service("seat@example.com"),
            access_token: "a".into(),
            subscription_type: "max".into(),
            rate_limit_tier: None,
            expires_at_unix: Some(NOW + 60.0),
            email_hint: Some("seat@example.com".into()),
            refresh_token: Some("r".into()),
            scopes: vec![],
            is_cli: false,
        };
        // The CLI login verified first, or renewal fails closed for its own reason.
        let cli = roster::RosterCredential {
            service: "cli".into(),
            access_token: "c".into(),
            email_hint: Some("live@example.com".into()),
            refresh_token: None,
            expires_at_unix: Some(NOW + 3600.0),
            is_cli: true,
            ..seat.clone()
        };
        let (usage, _) = ok_usage("").unwrap();
        let fetch = |c: &roster::RosterCredential| Ok((c.email_hint.clone().unwrap(), usage.clone()));
        let renewed = std::cell::Cell::new(0);
        let renew = |_: &roster::RosterCredential| {
            renewed.set(renewed.get() + 1);
            roster::RenewReply::Unavailable("offline".into())
        };
        let obs = collect_cycle(&store, &[cli.clone(), seat.clone()], NOW, &fetch, &renew, &|_| None);
        assert_eq!(renewed.get(), 0, "the poll spent a held refresh token");
        assert!(obs.renewal_failures[0].1.contains("switch-final"));
        // The control: released, the same seat is due and renews.
        store.release_renewals().unwrap();
        collect_cycle(&store, &[cli, seat], NOW, &fetch, &renew, &|_| None);
        assert_eq!(renewed.get(), 1);
    }

    #[test]
    fn an_unreadable_hold_file_holds_every_seat() {
        let store = scratch_store("corrupt-hold");
        std::fs::write(store.dir.root.join(tower_store::RENEWAL_HELD_FILE), b"{not json").unwrap();
        let seat = roster::RosterCredential {
            service: tower_keychain::seats::seat_service("seat@example.com"),
            access_token: "a".into(),
            subscription_type: "max".into(),
            rate_limit_tier: None,
            expires_at_unix: Some(NOW + 60.0),
            email_hint: Some("seat@example.com".into()),
            refresh_token: Some("r".into()),
            scopes: vec![],
            is_cli: false,
        };
        let cli = roster::RosterCredential {
            service: "cli".into(),
            access_token: "c".into(),
            email_hint: Some("live@example.com".into()),
            refresh_token: None,
            expires_at_unix: Some(NOW + 3600.0),
            is_cli: true,
            ..seat.clone()
        };
        let (usage, _) = ok_usage("").unwrap();
        let fetch = |c: &roster::RosterCredential| Ok((c.email_hint.clone().unwrap(), usage.clone()));
        let renewed = std::cell::Cell::new(0);
        let renew = |_: &roster::RosterCredential| {
            renewed.set(renewed.get() + 1);
            roster::RenewReply::Unavailable("offline".into())
        };
        collect_cycle(&store, &[cli, seat], NOW, &fetch, &renew, &|_| None);
        assert_eq!(renewed.get(), 0, "a hold nobody can read is a hold on everything");
        assert!(matches!(renew_seat_now(&store, "seat@example.com"), RenewReport::Refused("RenewalHeld", _)));
    }

    /// A Re-trust that did not end can have left any seat half done, a seat that an
    /// earlier switch-final released included. Until one ends, nothing renews.
    #[test]
    fn an_unfinished_re_trust_holds_every_seat() {
        let store = scratch_store("unfinished-holds");
        store.set_retrust_unfinished(true).unwrap();
        let seat = roster::RosterCredential {
            service: tower_keychain::seats::seat_service("seat@example.com"),
            access_token: "a".into(),
            subscription_type: "max".into(),
            rate_limit_tier: None,
            expires_at_unix: Some(NOW + 60.0),
            email_hint: Some("seat@example.com".into()),
            refresh_token: Some("r".into()),
            scopes: vec![],
            is_cli: false,
        };
        let cli = roster::RosterCredential {
            service: "cli".into(),
            access_token: "c".into(),
            email_hint: Some("live@example.com".into()),
            refresh_token: None,
            expires_at_unix: Some(NOW + 3600.0),
            is_cli: true,
            ..seat.clone()
        };
        let (usage, _) = ok_usage("").unwrap();
        let fetch = |c: &roster::RosterCredential| Ok((c.email_hint.clone().unwrap(), usage.clone()));
        let renewed = std::cell::Cell::new(0);
        let renew = |_: &roster::RosterCredential| {
            renewed.set(renewed.get() + 1);
            roster::RenewReply::Unavailable("offline".into())
        };
        collect_cycle(&store, &[cli.clone(), seat.clone()], NOW, &fetch, &renew, &|_| None);
        assert_eq!(renewed.get(), 0, "the poll renewed while Re-trust was unfinished");
        assert!(matches!(renew_seat_now(&store, "seat@example.com"), RenewReport::Refused("RenewalHeld", _)));
        // The control: once a Re-trust ends, the same seat renews.
        store.set_retrust_unfinished(false).unwrap();
        collect_cycle(&store, &[cli, seat], NOW, &fetch, &renew, &|_| None);
        assert_eq!(renewed.get(), 1);
    }

    #[test]
    fn no_text_promises_a_seat_from_a_sign_in() {
        let code = include_str!("lib.rs").split("mod tests").next().unwrap();
        for promise in ["to create one", "login rewrites", "to re-create", "retention on to"] {
            assert!(!code.contains(promise), "it says: {promise}");
        }
        assert!(HOW_SEATS_COME.contains("only by copying"));
    }

    #[test]
    fn a_manual_renewal_is_done_only_when_it_saved() {
        let pair = observation("live@example.com", Some("seat@example.com")).renewed.remove(0);
        let item = seat_payload("seat@example.com");
        assert!(matches!(saved_renewal("seat@example.com", &item, &pair, &|_| None), RenewReport::Renewed(_)));
        let failed = saved_renewal("seat@example.com", &item, &pair, &|_| Some("write failed (-25293)".into()));
        assert!(matches!(failed, RenewReport::Refused("NotSaved", ref why) if why.contains("-25293")));
    }

    /// Re-trust copies a seat, and a Forget right after must see that copy:
    /// a scan cached before the copy would leave it behind.
    #[test]
    fn forget_right_after_retrust_removes_the_copy() {
        let store = scratch_store("forget");
        let keychain: std::cell::RefCell<Vec<(String, String)>> = Default::default();
        let lock_path = store.dir.root.join(tower_store::SEATS_LOCK_FILE);
        let read = || {
            // The read happens inside the seat lock, never before it.
            let other = std::fs::File::open(&lock_path).unwrap();
            assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "read outside the seat lock");
            Ok(tower_keychain::seats::SeatReadout {
                records: keychain
                    .borrow()
                    .iter()
                    .map(|(service, account)| tower_keychain::seats::SeatRecord {
                        service: service.clone(),
                        account: account.clone(),
                        label: tower_keychain::seats::OWNERSHIP_MARKER.into(),
                        data: vec![],
                    })
                    .collect(),
                unreadable: vec![],
                not_kept: vec![],
                adopted: vec![],
            bundle_errors: vec![],
                pending: vec![],
            })
        };
        retrust_with(&store, || Ok(pending("copied@example.com")), |seat| {
            keychain.borrow_mut().push((seat.service.clone(), seat.account.clone()));
            None
        })
        .unwrap();
        let removed = forget_with(&store, read, |service, account| {
            keychain.borrow_mut().retain(|(s, a)| !(s == service && a == account));
            None
        })
        .unwrap();
        assert_eq!(removed, 1);
        assert!(keychain.borrow().is_empty(), "Forget left the copy behind");
    }

    /// A demo store's panel has a Re-trust button too. It must not reach the
    /// real keychain, or a seat copied there would be held in the demo store
    /// only, and the real poll would spend the Swift app's token.
    #[test]
    fn a_demo_store_does_no_seat_work_at_all() {
        let demo = demo_store("demo-seats");
        assert!(demo.dir.demo);
        let err = retrust_with(&demo, || panic!("demo re-trust read the keychain"), |_| panic!("copied")).err().unwrap();
        assert!(err.contains("demo"), "{err}");
        let err = forget_with(&demo, || panic!("demo forget read the keychain"), |_, _| panic!("removed")).unwrap_err();
        assert!(err.contains("demo"), "{err}");
        assert!(matches!(renew_seat_now(&demo, "seat@example.com"), RenewReport::Refused("DemoStore", _)));
        assert!(refresh_roster(&demo).error.unwrap().contains("demo"));
    }

    /// A seat payload whose access token is `token` and ends at `expires_unix`.
    fn dated_payload(email: &str, token: &str, expires_unix: u64) -> Vec<u8> {
        let mut dict = plist::Dictionary::new();
        dict.insert("email".into(), email.into());
        dict.insert("accessToken".into(), token.into());
        dict.insert("refreshToken".into(), format!("refresh-{token}").into());
        let expires = std::time::UNIX_EPOCH + std::time::Duration::from_secs(expires_unix);
        dict.insert("expiresAt".into(), plist::Value::Date(expires.into()));
        let mut out = Vec::new();
        plist::Value::Dictionary(dict).to_writer_binary(&mut out).unwrap();
        out
    }

    /// The Swift app's one keychain item, holding these seats.
    fn swift_bundle(signer: &str, seats: &[(&str, Vec<u8>)]) -> tower_keychain::seats::SeatRecord {
        use base64::Engine;
        use tower_keychain::seats::{seat_service, SeatRecord, BUNDLE_LABEL, BUNDLE_SERVICE, OWNERSHIP_MARKER};
        let entries: Vec<serde_json::Value> = seats
            .iter()
            .map(|(account, data)| {
                serde_json::json!({
                    "service": seat_service(account), "account": account, "label": OWNERSHIP_MARKER,
                    "data": base64::engine::general_purpose::STANDARD.encode(data),
                })
            })
            .collect();
        SeatRecord {
            service: BUNDLE_SERVICE.into(),
            account: signer.into(),
            label: BUNDLE_LABEL.into(),
            data: serde_json::to_vec(&entries).unwrap(),
        }
    }

    /// The token this build's own item holds for a seat.
    fn own_token(keychain: &tower_keychain::seats::fake::MemoryKeychain, account: &str) -> Option<String> {
        keychain
            .items
            .borrow()
            .iter()
            .find(|i| i.service == tower_keychain::seats::seat_service(account))
            .and_then(|i| roster::decode_seat_payload(&i.data))
            .map(|c| c.access_token)
    }

    /// Switch, Re-trust, go back, switch again. The Swift app renewed the seat
    /// in between, so the copy from the first switch holds a dead token.
    #[test]
    fn a_second_switch_takes_the_swift_apps_newer_seat() {
        use tower_keychain::seats::{fake, seat_service};
        let seat = "seat@example.com";
        let store = scratch_store("second-switch");
        let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
        let _installed = fake::install(keychain.clone());
        let bundle = |token: &str, expires| swift_bundle("signer", &[(seat, dated_payload(seat, token, expires))]);

        keychain.items.borrow_mut().push(bundle("first", 1_000));
        retrust(&store).map(|_| ()).unwrap();
        assert_eq!(own_token(&keychain, seat).as_deref(), Some("first"));

        // Back on the Swift app: it renews the seat and rewrites its bundle.
        keychain.items.borrow_mut()[0] = bundle("second", 2_000);
        let Ok(readout) = retrust(&store) else { panic!("re-trust failed") };
        assert_eq!(own_token(&keychain, seat).as_deref(), Some("second"), "the old copy was kept");
        assert_eq!(readout.adopted, vec![seat]);
        assert_eq!(readout.records.len(), 1, "replaced, not listed twice");
        assert_eq!(store.held_renewals().unwrap(), vec![seat]);

        assert_eq!(keychain.items.borrow().iter().filter(|i| i.service == seat_service(seat)).count(), 1);
    }

    /// A later expiry does not prove a later token: the provider picks each
    /// token's length. Only the hold does, because a held copy was never
    /// renewed here. Without it the local seat stays.
    #[test]
    fn retrust_keeps_the_local_seat_unless_its_hold_proves_the_order() {
        use tower_keychain::seats::fake;
        let seat = "seat@example.com";
        let store = scratch_store("unclear-order");
        let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
        let _installed = fake::install(keychain.clone());
        let bundle = |signer: &str, token: &str, expires| swift_bundle(signer, &[(seat, dated_payload(seat, token, expires))]);

        // switch-final was run: both apps may have renewed since.
        keychain.items.borrow_mut().push(bundle("signer-a", "copied", 1_000));
        retrust(&store).map(|_| ()).unwrap();
        store.release_renewals().unwrap();
        keychain.items.borrow_mut()[0] = bundle("signer-a", "later-expiry", 9_000);
        let Ok(readout) = retrust(&store) else { panic!("re-trust failed") };
        assert_eq!(own_token(&keychain, seat).as_deref(), Some("copied"));
        assert!(readout.adopted.is_empty());
        assert!(store.held_renewals().unwrap().is_empty(), "a seat that was kept is not held again");

        // Not held, two bundles disagree, and a new seat beside it: any disagreement
        // stops Re-trust before any copy, and the end with it.
        let new_seat = "new@example.com";
        keychain.items.borrow_mut().push(swift_bundle(
            "signer-b",
            &[(seat, dated_payload(seat, "another", 5_000)), (new_seat, dated_payload(new_seat, "fresh", 5_000))],
        ));
        assert!(retrust(&store).map(|_| ()).unwrap_err().contains("disagree"));
        assert_eq!(own_token(&keychain, new_seat), None, "a seat was copied beside a disagreement");
        assert!(finish_switch(&store).is_err(), "the end passed an unfinished Re-trust");
        keychain.items.borrow_mut().pop();

        // Held, but two bundles disagree: nothing says which one is live.
        store.hold_renewals(&[seat.to_string()]).unwrap();
        keychain.items.borrow_mut().push(bundle("signer-b", "another", 5_000));
        assert!(retrust(&store).map(|_| ()).unwrap_err().contains("disagree"));
        assert!(finish_switch(&store).is_err(), "the copy kept may be the older one");
        assert_eq!(own_token(&keychain, seat).as_deref(), Some("copied"));

        // One bundle agrees with the local seat and the other is stale: still
        // two versions. The stale one must not win as the only one that differs.
        for item in keychain.items.borrow_mut().iter_mut().filter(|i| i.account == "signer-a") {
            *item = bundle("signer-a", "copied", 1_000);
        }
        assert!(retrust(&store).map(|_| ()).unwrap_err().contains("disagree"));
        assert_eq!(own_token(&keychain, seat).as_deref(), Some("copied"), "a stale bundle replaced the live seat");
    }

    /// A seat that did not copy is said, and `switch-final` waits for a Re-trust
    /// that copied them all. Nor does it take a hold it cannot read for none.
    #[test]
    fn the_switch_is_final_only_after_every_seat_was_copied() {
        let store = scratch_store("final");
        let two = || {
            let mut both = pending("a@example.com");
            both.pending.extend(pending("b@example.com").pending);
            Ok(both)
        };
        // What is here once both are copied.
        let copied = || {
            let both: tower_keychain::seats::SeatReadout = two()?;
            Ok(tower_keychain::seats::SeatReadout { records: both.pending, pending: vec![], ..pending("a@example.com") })
        };
        let refused = |seat: &tower_keychain::seats::SeatRecord| (seat.account == "b@example.com").then(|| "write failed (-25293)".to_string());
        let said = retrust_with(&store, two, refused).map(|_| ()).unwrap_err();
        assert_eq!(said, "1 of 2 seats were not copied (write failed (-25293))");
        assert!(finish_with(&store, copied).unwrap_err().contains("did not copy every seat"));
        assert_eq!(store.held_renewals().unwrap().len(), 2, "the hold went anyway");
        // One that never got as far as copying is no better.
        retrust_with(&store, || Err("the scan was refused".into()), |_| None).map(|_| ()).unwrap_err();
        assert!(finish_with(&store, copied).is_err());

        retrust_with(&store, two, |_| None).map(|_| ()).unwrap();
        let hold = store.dir.root.join(tower_store::RENEWAL_HELD_FILE);
        let good = std::fs::read(&hold).unwrap();
        std::fs::write(&hold, "{not json").unwrap();
        assert!(finish_with(&store, copied).unwrap_err().contains("did not decode"));
        assert_eq!(std::fs::read(&hold).unwrap(), b"{not json", "a hold nobody can read was deleted");
        std::fs::write(&hold, good).unwrap();
        assert_eq!(finish_with(&store, copied), Ok(2));
        assert!(store.held_renewals().unwrap().is_empty());
        assert!(finish_with(&demo_store("final-demo"), copied).is_err());
    }

    /// An invented keychain that refuses to read the items of one account, or to
    /// list the bundles.
    struct Locked(tower_keychain::seats::fake::MemoryKeychain, &'static str);

    impl tower_keychain::seats::SeatOs for Locked {
        fn allow_dialog(&self, _: bool) {}
        fn list(&self, label: &str) -> Result<Vec<tower_keychain::seats::ListedRow>, String> {
            if label == tower_keychain::seats::BUNDLE_LABEL && self.1 == "list" {
                return Err("list failed (-25308)".into());
            }
            self.0.list(label)
        }
        fn read(&self, row: &tower_keychain::seats::ListedRow) -> Result<Option<Vec<u8>>, i32> {
            if row.account == self.1 { Err(-25308) } else { self.0.read(row) }
        }
        fn write(&self, seat: &tower_keychain::seats::SeatRecord) -> Option<String> {
            self.0.write(seat)
        }
        fn remove(&self, s: &str, a: &str, l: &str) -> Option<String> {
            self.0.remove(s, a, l)
        }
    }

    #[test]
    fn refused_cursor_item_offers_reconnect_on_the_row_without_repeating_a_panel_warning() {
        let store = scratch_store("cursor-reconnect");
        for _ in 0..2 {
            let reason = cursor_read_with(&store, Some(10.0), || true, || Err(-25293)).unwrap_err();
            let report = cursor_login_error(&store, &None, reason);
            assert!(report.warnings.is_empty());
            let rows = store.load().unwrap().accounts;
            let row = &rows["cursor:cursor@tower.local"];
            assert!(tower_providers::cursor::needs_connect(row.last_error.as_deref()));
        }
    }

    #[test]
    fn cursor_pause_survives_reopening_until_change_or_explicit_retrust() {
        use tower_keychain::seats::fake;
        let _installed = fake::install(std::rc::Rc::new(fake::MemoryKeychain::default()));
        let store = scratch_store("cursor-pause");
        let other = Store::new(store.dir.clone());
        let deny = || Err(-25293);
        assert_eq!(cursor_read_with(&store, Some(10.0), || true, deny), Err("Connect Cursor in Tower again."));
        assert!(cursor_read_with(&other, Some(10.0), || true, || panic!("repeated refused read")).is_err());
        let bytes = || Ok(Some(vec![7]));
        assert_eq!(cursor_read_with(&store, Some(11.0), || true, bytes), Ok(Some(vec![7])));
        assert!(cursor_read_with(&store, Some(11.0), || true, deny).is_err());
        retrust(&other).unwrap();
        assert_eq!(cursor_read_with(&store, Some(11.0), || true, bytes), Ok(Some(vec![7])));
    }

    #[test]
    fn failed_pause_writes_keep_both_kinds_in_memory() {
        let store = scratch_store("read-only-pauses");
        let other = Store::new(store.dir.clone());
        for file in ["login-read-pauses.json", "seat-read-pauses.json"] {
            let tmp = store.dir.root.join(file).with_extension(format!("tmp-{}", std::process::id()));
            std::fs::create_dir(tmp).unwrap();
        }
        assert_eq!(cursor_read_with(&store, Some(12.0), || true, || Err(-25308)), Err(PAUSE_SAVE));
        assert!(cursor_read_with(&other, Some(12.0), || true, || panic!("lost pause")).is_err());
        let paused = std::collections::HashMap::from([("demo".into(), -25293)]);
        assert!(store.save_read_pauses(&paused).is_err());
        assert_eq!(other.read_pauses().unwrap(), paused);
        store.save_read_pauses(&Default::default()).unwrap();
        assert!(other.read_pauses().unwrap().is_empty());
    }

    #[test]
    fn damaged_pause_file_does_not_drop_the_active_result() {
        let store = scratch_store("damaged-login-file");
        std::fs::write(store.dir.root.join("login-read-pauses.json"), b"bad").unwrap();
        let (result, saved) = login_read(&store, |_| Ok(Some(7)));
        assert_eq!(result, Ok(Some(7)));
        assert!(!saved);
    }

    #[test]
    fn failed_retained_scan_keeps_the_active_update_and_previous_rows() {
        let store = scratch_store("partial");
        let first = observation("other@example.com", None);
        finish_cycle(&store, &first, &[], Some(&[]), 100.0, &|_, _, _| None);
        let active = observation("active@example.com", None);
        let report = finish_cycle(&store, &active, &[], None, 200.0, &|_, _, _| None);
        assert_eq!(report.warnings, [PARTIAL]);
        assert_eq!(report.captured.as_deref(), Some("active@example.com"));
        let accounts = store.load().unwrap().accounts;
        assert_eq!(accounts["active@example.com"].captured_at, Some(200.0));
        assert!(accounts["other@example.com"].last_error.is_none());
    }

    #[test]
    fn without_a_cli_login_even_the_last_refused_row_gets_a_click_action() {
        use tower_keychain::seats::fake;
        const DESK: &str = "desk@example.com";
        let store = scratch_store("all-refused");
        let memory = fake::MemoryKeychain::default();
        memory.write(&pending(DESK).pending.remove(0));
        let _installed = fake::install(std::rc::Rc::new(Locked(memory, DESK)));
        for _ in 0..2 {
            let report = with_seat_lock(&store, || refresh_retained(&store, "demo", vec![])).unwrap();
            assert!(report.error.unwrap().contains("Re-trust"));
            let rows = store.load().unwrap().accounts;
            let row = &rows[DESK];
            assert!(row.needs_retrust());
            assert!(row.captured_at.is_none());
            let (active, resting) = tower_core::partition(
                std::slice::from_ref(row), tower_core::RestRule::Either, 42.0, None,
            );
            assert!(active.is_empty());
            assert_eq!(resting[0].1.text(), "needs your click");
            assert!(!resting[0].1.is_time_gated());
        }
        assert_eq!(store.read_pauses().unwrap().len(), 1);
        assert_eq!(forget_seats(&store), Ok(1));
        assert!(store.read_pauses().unwrap().is_empty());
    }

    #[test]
    fn retrust_one_preserves_other_pauses_and_never_imports_or_renews() {
        use std::{cell::{Cell, RefCell}, rc::Rc};
        use tower_keychain::seats::{fake, ListedRow, SeatOs, SeatRecord, OWNERSHIP_MARKER};
        const FIRST: &str = "desk@example.invalid";
        const SECOND: &str = "studio@example.invalid";
        #[derive(Default)]
        struct Keychain {
            items: fake::MemoryKeychain,
            reads: RefCell<Vec<(String, bool)>>,
            locked: Cell<bool>,
            dialog: Cell<bool>,
            grant: Cell<bool>,
            keep: Cell<bool>,
            readable: Cell<bool>,
            lists: Cell<usize>,
        }
        impl SeatOs for Keychain {
            fn unlocked(&self) -> bool { !self.locked.get() }
            fn allow_dialog(&self, yes: bool) { self.dialog.set(yes); }
            fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> {
                assert_eq!(label, OWNERSHIP_MARKER, "row action looked for Swift bundles");
                self.lists.set(self.lists.get() + 1);
                self.items.list(label)
            }
            fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, i32> {
                self.reads.borrow_mut().push((row.account.clone(), self.dialog.get()));
                if self.readable.get() || (self.dialog.get() && self.grant.get()) {
                    self.items.read(row)
                } else {
                    Err(-25293)
                }
            }
            fn write(&self, seat: &SeatRecord) -> Option<String> {
                assert!(!self.dialog.get());
                assert_eq!(seat.account, SECOND);
                assert_eq!(seat.data, self.items.items.borrow()[1].data);
                self.readable.set(self.keep.get());
                None
            }
            fn remove(&self, _: &str, _: &str, _: &str) -> Option<String> { panic!("removed an item") }
        }
        let io = Rc::new(Keychain::default());
        let _installed = fake::install(io.clone());
        for account in [FIRST, SECOND] {
            io.items.write(&pending(account).pending.remove(0));
        }
        let store = scratch_store("retrust-one");
        with_seat_lock(&store, || refresh_retained(&store, "demo", vec![])).unwrap();
        let original = store.read_pauses().unwrap();
        assert_eq!(original.len(), 2);
        let logins = std::collections::HashMap::from([("cursor".into(), Some(42.0)), ("active".into(), None)]);
        store.save_login_pauses(&logins).unwrap();
        store.hold_renewals(&[FIRST.into()]).unwrap();
        store.set_retrust_unfinished(true).unwrap();
        let before = std::fs::read(store.dir.accounts_path()).unwrap();
        io.reads.borrow_mut().clear();
        assert!(retrust_one(&demo_store("retrust-one-demo"), SECOND).is_err());
        assert!(retrust_one(&store, "missing@example.invalid").is_err());
        io.locked.set(true);
        assert!(retrust_one(&store, SECOND).is_err());
        io.locked.set(false);
        assert!(io.reads.borrow().is_empty());
        // Denial and one-time consent both have to preserve every pause.
        for (grant, keep) in [(false, false), (true, false), (true, true)] {
            io.grant.set(grant);
            io.keep.set(keep);
            assert_eq!(retrust_one(&store, SECOND).is_ok(), keep);
            assert!(!io.dialog.get());
            let reads = io.reads.take();
            assert!(reads.iter().all(|(id, _)| id == SECOND));
            assert_eq!(reads.iter().filter(|(_, dialog)| *dialog).count(), 1);
            assert_eq!(reads.len(), if grant { 3 } else { 2 });
            if !keep { assert_eq!(store.read_pauses().unwrap(), original); }
        }
        let other = Store::new(store.dir.clone());
        assert_eq!(other.read_pauses().unwrap().len(), 1);
        assert!(retrust_one(&other, SECOND).is_err(), "a stale second click read the item");
        assert!(io.reads.borrow().is_empty());
        assert_eq!(io.lists.get(), 1, "only the setup scan should list items");
        assert_eq!(other.login_pauses(), (logins, true));
        assert!(other.retrust_unfinished().unwrap());
        assert_eq!(other.held_renewals().unwrap(), [FIRST]);
        assert_eq!(std::fs::read(other.dir.accounts_path()).unwrap(), before);
        with_seat_lock(&other, || scan_retained(&other, false)).unwrap().unwrap();
        assert_eq!(io.reads.take(), [(SECOND.to_string(), false)]);
        // The other item is now readable without a dialog.
        retrust_one(&other, FIRST).unwrap();
        assert_eq!(io.reads.take(), [(FIRST.to_string(), false)]);
        assert!(other.read_pauses().unwrap().is_empty());
    }

    #[test]
    fn refused_item_waits_for_retrust_across_processes_and_other_seats_keep_reading() {
        use std::{cell::Cell, rc::Rc};
        use tower_keychain::seats::{fake, ListedRow, SeatOs, SeatRecord};
        const BLOCKED: &str = "desk@example.com";
        const LIVE: &str = "studio@example.com";
        #[derive(Default)]
        struct Counting {
            items: fake::MemoryKeychain,
            blocked: Cell<usize>,
            live: Cell<usize>,
            allow: Cell<bool>,
            dialog: Cell<bool>,
        }
        impl SeatOs for Counting {
            fn allow_dialog(&self, yes: bool) { self.dialog.set(yes); }
            fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> { self.items.list(label) }
            fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, i32> {
                if row.account == BLOCKED {
                    self.blocked.set(self.blocked.get() + 1);
                    if !self.allow.get() { return Err(-25293); }
                } else {
                    self.live.set(self.live.get() + 1);
                }
                self.items.read(row)
            }
            fn write(&self, seat: &SeatRecord) -> Option<String> { self.items.write(seat) }
            fn remove(&self, s: &str, a: &str, l: &str) -> Option<String> { self.items.remove(s, a, l) }
        }
        let io = Rc::new(Counting::default());
        let _fake = fake::install(io.clone());
        for account in [BLOCKED, LIVE] {
            io.items.write(&pending(account).pending.remove(0));
        }
        let store = scratch_store("pause");
        store.hold_renewals(&[BLOCKED.into()]).unwrap();
        let reopened = Store::new(store.dir.clone());
        for db in [&store, &reopened, &store] {
            assert!(finish_switch(db).is_err());
            assert!(!io.dialog.get());
        }
        assert_eq!(io.live.get(), 3);
        assert_eq!(io.blocked.get(), 1, "a timer or another process retried a refused item");
        let _ = retrust(&store);
        let after_denial = io.blocked.get();
        assert!(after_denial > 1);
        io.allow.set(true);
        assert!(finish_switch(&store).is_err(), "a denied click must leave the pause in place");
        assert_eq!(io.blocked.get(), after_denial);
        retrust(&store).unwrap();
        assert_eq!(finish_switch(&reopened), Ok(1));
        assert!(!io.dialog.get());
    }

    /// A held copy here that does not read may be stale, and the Swift app has a
    /// newer one that cannot replace it. Neither step may pass it by.
    #[test]
    fn a_held_seat_that_does_not_read_here_stops_re_trust_and_the_end() {
        use tower_keychain::seats::fake;
        const SEAT: &str = "seat@example.com";
        let store = scratch_store("held-unreadable");
        let memory = fake::MemoryKeychain::default();
        memory.write(&tower_keychain::seats::SeatRecord { data: dated_payload(SEAT, "stale", 1_000), ..pending(SEAT).pending.remove(0) });
        memory.items.borrow_mut().push(swift_bundle("signer", &[(SEAT, dated_payload(SEAT, "live", 5_000))]));
        store.hold_renewals(&[SEAT.to_string()]).unwrap();
        let _installed = fake::install(std::rc::Rc::new(Locked(memory, SEAT)));
        let said = retrust(&store).map(|_| ()).expect_err("Re-trust passed over a seat it could not read");
        assert!(said.contains("a seat item here does not read"), "{said}");
        assert!(said.contains("Allow") && !said.contains("Press Forget"), "{said}");
        // Whatever an earlier run left: the seats themselves are looked at.
        store.set_retrust_unfinished(false).unwrap();
        assert!(finish_switch(&store).unwrap_err().contains("1 of 1"));
        assert_eq!(store.held_renewals().unwrap(), [SEAT]);
    }

    /// The first Re-trust, and two saved versions of a seat: nothing says which one
    /// is live, so none is copied as if it were.
    #[test]
    fn two_versions_of_a_new_seat_are_not_a_copy() {
        use tower_keychain::seats::fake;
        const SEAT: &str = "seat@example.com";
        let store = scratch_store("new-disagree");
        let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
        for (signer, token, expires) in [("signer-a", "one", 1_000), ("signer-b", "two", 9_000)] {
            let other = ("other@example.com", dated_payload("other@example.com", "fine", 1_000));
            keychain.items.borrow_mut().push(swift_bundle(signer, &[(SEAT, dated_payload(SEAT, token, expires)), other]));
        }
        let _installed = fake::install(keychain.clone());
        let said = retrust(&store).map(|_| ()).expect_err("it chose one");
        assert!(said.contains("disagree"), "{said}");
        assert_eq!(own_token(&keychain, SEAT), None);
        assert_eq!(own_token(&keychain, "other@example.com"), None, "it says that nothing was changed");
        // No way out is promised: the Swift app's own merge can keep the older one.
        assert!(said.contains("No seat was copied, and this app renews no seat until a Re-trust ends. Keep using the Swift app") && !said.contains("Nothing was changed"), "{said}");
        assert!(!said.contains("Forget") && !said.contains("Re-trust there") && !said.contains("again"), "{said}");
        assert!(finish_switch(&store).is_err());
    }

    /// Any item here that is not exactly the seat it names stops Re-trust before it
    /// decides anything: passed over, it would hide the seat the Swift app has.
    #[test]
    fn a_wrong_item_here_stops_re_trust_before_any_copy() {
        use tower_keychain::seats::fake;
        let payload = |email: &str| dated_payload(email, "token", 1_000);
        for (what, account, data) in [
            ("another account's seat", "a@example.com", payload("b@example.com")),
            ("its own account spelled differently", "A@example.com", payload("a@example.com")),
            ("a seat spelled differently from the Swift app's", "A@example.com", payload("A@example.com")),
            ("no seat", "a@example.com", b"payload".to_vec()),
        ] {
            let store = scratch_store("wrong-item");
            let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
            keychain.write(&tower_keychain::seats::SeatRecord { data, ..pending(account).pending.remove(0) });
            let both = [("a@example.com", payload("a@example.com")), ("x@example.com", payload("x@example.com"))];
            keychain.items.borrow_mut().push(swift_bundle("signer", &both));
            let _installed = fake::install(keychain.clone());
            let said = retrust(&store).map(|_| ()).expect_err(what);
            assert!(said.contains("No seat was copied, and this app renews no seat until a Re-trust ends. Keep using the Swift app") && !said.contains("Nothing was changed"), "{what}: {said}");
            assert_eq!(own_token(&keychain, "x@example.com"), None, "copied despite {what}");
            assert!(store.held_renewals().unwrap().is_empty() && finish_switch(&store).is_err(), "{what}");
        }
    }

    /// An item here that names one account and holds another's seat: the hold is by
    /// name and the renewal by content, so neither may go by it.
    #[test]
    fn a_seat_item_that_holds_another_account_is_no_seat() {
        use tower_keychain::seats::fake;
        let store = scratch_store("mislabelled");
        let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
        let named_a = tower_keychain::seats::SeatRecord { data: dated_payload("b@example.com", "b", 1_000), ..pending("a@example.com").pending.remove(0) };
        keychain.write(&named_a);
        let _installed = fake::install(keychain.clone());
        store.hold_renewals(&["a@example.com".to_string()]).unwrap();
        assert!(finish_switch(&store).unwrap_err().contains("1 of 1"));
        assert!(roster::seat_in(&named_a).is_none(), "the poll would renew a seat nobody holds");
        let seat = pending("a@example.com").pending.remove(0);
        assert!(roster::seat_in(&seat).is_some());
        // The same account to a reader, but not to the keychain: a renewal would find
        // no item to save to.
        let respelled = tower_keychain::seats::SeatRecord { account: "A@example.com".into(), ..seat.clone() };
        assert!(roster::seat_in(&respelled).is_none(), "spelled differently");
        let elsewhere = tower_keychain::seats::SeatRecord { service: tower_keychain::seats::seat_service("x@example.com"), ..seat };
        assert!(roster::seat_in(&elsewhere).is_none(), "under another seat's service");
    }

    /// Forget takes the hold with the seats, and the end never counts a seat that is
    /// not there.
    #[test]
    fn a_forgotten_seat_is_not_held_and_never_counted() {
        use tower_keychain::seats::fake;
        const SEAT: &str = "seat@example.com";
        let store = scratch_store("forgotten");
        let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
        keychain.items.borrow_mut().push(swift_bundle("signer", &[(SEAT, dated_payload(SEAT, "live", 5_000))]));
        let _installed = fake::install(keychain.clone());
        retrust(&store).map(|_| ()).unwrap();
        assert_eq!(forget_seats(&store), Ok(1));
        assert!(store.held_renewals().unwrap().is_empty(), "the hold outlived its seat");
        assert_eq!(finish_switch(&store), Ok(0));
        // A hold left by an older version, for a seat that is gone.
        store.hold_renewals(&[SEAT.to_string()]).unwrap();
        assert!(finish_switch(&store).unwrap_err().contains("1 of 1"));
        assert_eq!(store.held_renewals().unwrap(), [SEAT]);
    }

    /// One bundle that will not read, or not as what it should be, may hold the
    /// live version of any seat. So nothing is copied, and the error says so.
    #[test]
    fn retrust_copies_nothing_when_any_version_is_unreadable() {
        use tower_keychain::seats::{fake, seat_service, OWNERSHIP_MARKER};
        const SEAT: &str = "seat@example.com";
        let entry = |data: &str| {
            serde_json::to_vec(&serde_json::json!([
                {"service": seat_service(SEAT), "account": SEAT, "label": OWNERSHIP_MARKER, "data": data}
            ]))
            .unwrap()
        };
        for (what, locked, second) in [
            ("a bundle the keychain refuses", "signer-b", None),
            ("a bundle list the keychain refuses", "list", None),
            ("a bundle that is no list", "", Some(b"not json".to_vec())),
            ("an entry without its fields", "", Some(b"[{\"service\":\"x\"}]".to_vec())),
            ("an entry whose data does not decode", "", Some(entry("***"))),
            ("an entry that is no seat", "", Some(entry("cGF5bG9hZA=="))),
            ("an entry that holds another account's seat", "", Some({
                use base64::Engine;
                entry(&base64::engine::general_purpose::STANDARD.encode(dated_payload("b@example.com", "b", 5_000)))
            })),
        ] {
            let store = scratch_store("unreadable-version");
            let memory = fake::MemoryKeychain::default();
            let mut other = swift_bundle("signer-b", &[(SEAT, dated_payload(SEAT, "other", 5_000))]);
            if let Some(data) = second {
                other.data = data;
            }
            memory.items.borrow_mut().extend([swift_bundle("signer-a", &[(SEAT, dated_payload(SEAT, "stale", 1_000))]), other]);
            let keychain = std::rc::Rc::new(Locked(memory, locked));
            let _installed = fake::install(keychain.clone());
            let said = retrust(&store).map(|_| ()).err();
            assert_eq!(own_token(&keychain.0, SEAT), None, "copied despite {what}");
            assert!(said.unwrap_or_default().contains("no seat was copied"), "silent about {what}");
            assert!(store.held_renewals().unwrap().is_empty());
        }
    }

    /// The public Forget, against an invented keychain: a scan is cached, a
    /// second seat appears behind its back, and Forget must remove both.
    #[test]
    fn public_forget_removes_a_seat_the_cached_scan_never_saw() {
        use tower_keychain::seats::{fake, read_seats, seat_service, SeatRecord, OWNERSHIP_MARKER};
        let seat = |account: &str| SeatRecord {
            service: seat_service(account),
            account: account.into(),
            label: OWNERSHIP_MARKER.into(),
            data: b"payload".to_vec(),
        };
        let store = scratch_store("forget-wiring");
        let keychain = std::rc::Rc::new(fake::MemoryKeychain::default());
        keychain.items.borrow_mut().push(seat("first@example.com"));
        let _installed = fake::install(keychain.clone());
        // SeatReadout has no Debug on purpose (it carries tokens), so no unwrap.
        let Ok(primed) = read_seats(false) else { panic!("the cached scan failed") };
        assert_eq!(primed.records.len(), 1);
        keychain.items.borrow_mut().push(seat("second@example.com"));
        assert_eq!(forget_seats(&store).unwrap(), 2);
        assert!(keychain.items.borrow().is_empty(), "Forget left a seat behind");
    }

    #[test]
    fn seat_work_runs_only_inside_the_seat_lock() {
        let store = scratch_store("seat-lock");
        let path = store.dir.root.join(tower_store::SEATS_LOCK_FILE);
        let held = with_seat_lock(&store, || {
            // While the work runs, nobody else can take the lock.
            let other = std::fs::File::open(&path).unwrap();
            matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock))
        })
        .unwrap();
        assert!(held, "the lock was not held during the work");
        let free = std::fs::File::open(&path).unwrap();
        assert!(free.try_lock().is_ok(), "the lock outlived the work");
        drop(free);

        let blocked = scratch_store("seat-lock-dir");
        std::fs::create_dir(blocked.dir.root.join(tower_store::SEATS_LOCK_FILE)).unwrap();
        let err = with_seat_lock(&blocked, || panic!("ran without the lock")).err().unwrap();
        assert!(err.contains("seat lock"), "{err}");
        assert!(forget_with(&blocked, || panic!("read without the lock"), |_, _| None).is_err());
        // Last, and only reached when the lock checks above held: the poll on a
        // real (not demo) store stops at the lock, before any keychain read.
        let poll = refresh_roster(&blocked);
        assert!(poll.error.as_deref().unwrap_or("").contains("seat lock"), "{:?}", poll.error);
    }

    #[test]
    fn no_seat_lock_means_no_read_no_copy_no_renew() {
        let store = scratch_store("no-lock");
        std::fs::create_dir(store.dir.root.join(tower_store::SEATS_LOCK_FILE)).unwrap();
        let err = retrust_with(&store, || panic!("re-trust read the keychain without the seat lock"), |_| panic!("copied"))
            .err()
            .expect("re-trust fails without the lock");
        assert!(err.contains("seat lock"), "{err}");
        assert!(matches!(renew_seat_now(&store, "seat@example.com"), RenewReport::Refused("SeatsLocked", _)));
    }

    /// A stop asked for during a renewal waits until its token is saved. Runs this
    /// test binary once more, because the thing under test ends the process.
    #[test]
    fn a_stop_waits_for_the_renewal_under_way_and_for_nothing_else() {
        const CHILD: &str = "TOWER_TEST_STOP_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let (began, wait) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let seat = roster::RosterCredential {
                    service: tower_keychain::seats::seat_service("seat@example.com"),
                    access_token: "a".into(),
                    subscription_type: "max".into(),
                    rate_limit_tier: None,
                    expires_at_unix: Some(NOW + 60.0),
                    email_hint: Some("seat@example.com".into()),
                    refresh_token: Some("r".into()),
                    scopes: vec![],
                    is_cli: false,
                };
                let cli = roster::RosterCredential {
                    service: "cli".into(),
                    access_token: "c".into(),
                    email_hint: Some("live@example.com".into()),
                    expires_at_unix: Some(NOW + 3600.0),
                    is_cli: true,
                    ..seat.clone()
                };
                let renew = |_: &roster::RosterCredential| {
                    began.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    roster::RenewReply::Renewed {
                        access_token: "new".into(),
                        refresh_token: "new-r".into(),
                        scopes: vec![],
                        expires_at_unix: NOW + 28_800.0,
                    }
                };
                let save = |_: &roster::RenewedPair| {
                    println!("SAVED");
                    None
                };
                let (usage, _) = ok_usage("").unwrap();
                let fetch = |c: &roster::RosterCredential| {
                    if !c.is_cli {
                        // The rest of the roster: a stop does not wait for it.
                        std::thread::sleep(std::time::Duration::from_secs(20));
                        println!("WAITED FOR THE ROSTER");
                    }
                    Ok((c.email_hint.clone().unwrap(), usage.clone()))
                };
                roster::collect_holding(&[cli, seat], NOW, &fetch, &renew, &save, &[]);
            });
            wait.recv().unwrap();
            exit_when_idle(0);
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "tests::a_stop_waits_for_the_renewal_under_way_and_for_nothing_else"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{said}");
        assert!(said.contains("SAVED"), "it ended with an unsaved token: {said}");
        assert!(!said.contains("WAITED FOR THE ROSTER"), "{said}");
    }

    /// Re-trust writes each seat back, and a stop waits for that write and its
    /// check. It does not wait for the person at the dialog.
    #[test]
    fn a_stop_waits_for_a_write_back_and_not_for_the_dialog() {
        use tower_keychain::seats::{fake, ListedRow, SeatOs, SeatRecord, OWNERSHIP_MARKER};
        const CHILD: &str = "TOWER_TEST_WRITE_BACK_CHILD";
        struct Slow {
            began: std::sync::mpsc::Sender<()>,
            at_the_dialog: bool,
            dialog: std::cell::Cell<bool>,
            written: std::cell::Cell<bool>,
        }
        impl SeatOs for Slow {
            fn allow_dialog(&self, allowed: bool) {
                self.dialog.set(allowed);
            }
            fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> {
                let account = "seat@example.com".to_string();
                let service = tower_keychain::seats::seat_service(&account);
                Ok(if label == OWNERSHIP_MARKER { vec![ListedRow { service, account, label: label.into() }] } else { vec![] })
            }
            fn read(&self, _: &ListedRow) -> Result<Option<Vec<u8>>, i32> {
                if self.written.get() {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    println!("CHECKED");
                } else if !self.dialog.get() {
                    return Err(-25293);
                } else if self.at_the_dialog {
                    self.began.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_secs(20));
                    println!("WAITED FOR THE PERSON");
                }
                Ok(Some(b"seat".to_vec()))
            }
            fn write(&self, _: &SeatRecord) -> Option<String> {
                self.began.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.written.set(true);
                None
            }
            fn remove(&self, _: &str, _: &str, _: &str) -> Option<String> {
                panic!("re-trust removed a seat")
            }
        }
        if let Ok(stage) = std::env::var(CHILD) {
            let (began, wait) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _keychain = fake::install(std::rc::Rc::new(Slow {
                    began,
                    at_the_dialog: stage == "dialog",
                    dialog: Default::default(),
                    written: Default::default(),
                }));
                let _ = tower_keychain::seats::read_seats(true);
                std::thread::sleep(std::time::Duration::from_secs(20));
            });
            wait.recv().unwrap();
            exit_when_idle(0);
        }
        let stop_during = |stage: &str| {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", "tests::a_stop_waits_for_a_write_back_and_not_for_the_dialog"])
                .env(CHILD, stage)
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let said = stop_during("write");
        assert!(said.contains("CHECKED"), "it ended before the write was proven: {said}");
        let said = stop_during("dialog");
        assert!(!said.contains("WAITED FOR THE PERSON"), "{said}");
    }

    #[test]
    fn a_new_cursor_sign_in_is_saved_under_the_seat_lock_and_a_failure_is_said() {
        use tower_keychain::seats::{fake, ListedRow, SeatOs, SeatRecord};
        struct Keychain {
            lock: std::path::PathBuf,
            answer: Option<String>,
            saved: std::cell::RefCell<Vec<SeatRecord>>,
        }
        impl SeatOs for Keychain {
            fn allow_dialog(&self, _: bool) {}
            fn list(&self, _: &str) -> Result<Vec<ListedRow>, String> {
                Ok(vec![])
            }
            fn read(&self, _: &ListedRow) -> Result<Option<Vec<u8>>, i32> {
                Ok(None)
            }
            fn write(&self, seat: &SeatRecord) -> Option<String> {
                let other = std::fs::File::open(&self.lock).unwrap();
                assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "saved outside the lock");
                self.saved.borrow_mut().push(seat.clone());
                self.answer.clone()
            }
            fn remove(&self, _: &str, _: &str, _: &str) -> Option<String> {
                panic!("removed")
            }
        }
        let store = scratch_store("cursor-save");
        let pair = tower_providers::cursor_signin::Tokens { access_token: "a".into(), refresh_token: "r".into() };
        for answer in [None, Some("write failed (-25293)".to_string())] {
            let keychain = std::rc::Rc::new(Keychain {
                lock: store.dir.root.join(tower_store::SEATS_LOCK_FILE),
                answer: answer.clone(),
                saved: Default::default(),
            });
            let _installed = fake::install(keychain.clone());
            assert_eq!(save_cursor_signin(&store, &pair).err(), answer);
            assert_eq!(keychain.saved.borrow()[0].service, tower_providers::cursor::SIGNIN_SERVICE);
        }
        assert!(save_cursor_signin(&demo_store("cursor-demo"), &pair).is_err(), "a demo wrote the real keychain");
    }

    /// A Cursor sign-in that expires `secs` from NOW.
    fn cursor_tokens(refresh: &str, secs: f64) -> tower_providers::cursor::Tokens {
        use base64::Engine;
        let exp = (NOW + tower_core::APPLE_EPOCH_OFFSET + secs) as i64;
        let body = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{{\"exp\":{exp}}}"));
        tower_providers::cursor::Tokens { access_token: format!("h.{body}.s"), refresh_token: refresh.into() }
    }

    #[test]
    fn the_cursor_renewal_runs_under_the_seat_lock_from_a_fresh_read() {
        use tower_providers::cursor::Renewal;
        const MONTH: f64 = 30.0 * 86_400.0;
        let store = scratch_store("cursor-lock");
        let path = store.dir.root.join(tower_store::SEATS_LOCK_FILE);
        let locked = || matches!(std::fs::File::open(&path).unwrap().try_lock(), Err(std::fs::TryLockError::WouldBlock));
        let item = |t: &tower_providers::cursor::Tokens| serde_json::to_vec(t).ok();
        let old = || cursor_tokens("old", 3_600.0);

        let saved = std::cell::RefCell::new(Vec::new());
        let got = renew_cursor(&store, old(), NOW, || item(&old()), |r| {
            assert!(locked() && r == "old");
            Renewal::Renewed(cursor_tokens("new", MONTH))
        }, |data| {
            assert!(locked(), "saved outside the lock");
            *saved.borrow_mut() = data.to_vec();
            None
        }, || None);
        assert_eq!(got.ok().unwrap().refresh_token, "new");
        assert!(String::from_utf8_lossy(&saved.borrow()).contains("\"new\""));

        // Another process renewed it meanwhile: its pair is used, nothing is spent.
        let got = renew_cursor(&store, old(), NOW, || item(&cursor_tokens("theirs", MONTH)), |_| panic!("spent a dead token"), |_| None, || None);
        assert_eq!(got.ok().unwrap().refresh_token, "theirs");

        // The item does not read, or not as a sign-in: it may hold a fresh pair
        // this process cannot see, so nothing is spent and nothing is deleted.
        for unreadable in [None, Some(b"not a sign-in".to_vec())] {
            let spend = |_: &str| -> Renewal { panic!("spent a token without a readable item") };
            let delete = || -> Option<String> { panic!("deleted a sign-in it could not read") };
            let got = renew_cursor(&store, old(), NOW, || unreadable.clone(), spend, |_| None, delete);
            assert_eq!(got.ok().unwrap().refresh_token, "old", "the current one serves while it lasts");
            let gone = cursor_tokens("old", -60.0);
            let got = renew_cursor(&store, gone, NOW, || unreadable.clone(), spend, |_| None, delete);
            assert!(got.err().unwrap().contains("did not read"));
        }

        // Cursor ends the old pair, but someone connected anew meanwhile.
        let reads = std::cell::Cell::new(0);
        let replaced = || {
            reads.set(reads.get() + 1);
            item(&if reads.get() == 1 { old() } else { cursor_tokens("theirs", MONTH) })
        };
        let got = renew_cursor(&store, old(), NOW, replaced, |_| Renewal::LoggedOut, |_| None, || panic!("deleted a fresh sign-in"));
        assert_eq!(got.ok().unwrap().refresh_token, "theirs");
        let deleted = std::cell::Cell::new(false);
        let got = renew_cursor(&store, old(), NOW, || item(&old()), |_| Renewal::LoggedOut, |_| None, || {
            deleted.set(true);
            None
        });
        assert!(got.is_err() && deleted.get(), "a dead sign-in still goes");

        // A new sign-in that did not save is said, not used in silence.
        let got = renew_cursor(&store, old(), NOW, || item(&old()), |_| Renewal::Renewed(cursor_tokens("new", MONTH)), |_| Some("-25293".into()), || None);
        assert!(got.err().unwrap().contains("did not save (-25293)"));

        // No lock: nothing renews; the current sign-in serves while it lasts.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let no_renewal = |_: &str| -> Renewal { panic!("renewed without the lock") };
        assert_eq!(renew_cursor(&store, old(), NOW, || None, no_renewal, |_| None, || None).ok().unwrap().refresh_token, "old");
        let expired = renew_cursor(&store, cursor_tokens("old", -60.0), NOW, || None, no_renewal, |_| None, || None);
        assert!(expired.err().unwrap().contains("seat lock"));
    }

    #[test]
    fn a_cycle_records_the_login_its_own_profile_fetch_proved() {
        let store = scratch_store("active");
        let obs = observation("live@example.com", None);
        let report = finish_cycle(&store, &obs, &[], Some(&[]), 100.0, &|_, _, _| None);
        assert_eq!(report.captured.as_deref(), Some("live@example.com"));
        let seat = store.load_active_seat().expect("the active seat was recorded");
        assert_eq!(seat.email, "live@example.com");
        assert_eq!(seat.token_digest, tower_keychain::sha256_hex("token-live@example.com"));
        assert_eq!(seat.schema, 2);
    }

    #[test]
    fn a_renewed_token_that_did_not_save_is_loud_on_its_row() {
        let store = scratch_store("lost");
        let items = vec![("svc-seat@example.com".to_string(), "seat@example.com".to_string(), seat_payload("seat@example.com"))];
        let mut obs = observation("live@example.com", Some("seat@example.com"));
        let why = save_renewed(&items, &obs.renewed[0], &|svc, acct, _| {
            assert_eq!((svc, acct), ("svc-seat@example.com", "seat@example.com"));
            Some("write failed (-25293)".into())
        });
        obs.unsaved = vec![("svc-seat@example.com".into(), why.expect("a failed write is reported"))];
        assert!(save_renewed(&[], &obs.renewed[0], &|_, _, _| None).is_some(), "a pair with nowhere to go is not saved");
        finish_cycle(&store, &obs, &items, Some(&[]), 100.0, &|_, _, _| panic!("a renewed pair is saved during the walk"));
        let rows = store.load().unwrap().accounts;
        let why = rows["seat@example.com"].last_error.clone().unwrap();
        assert!(why.contains("did not save") && why.contains("-25293"), "{why}");
        assert!(rows["live@example.com"].last_error.is_none());
    }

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
