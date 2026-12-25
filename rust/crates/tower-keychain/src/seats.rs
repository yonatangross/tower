//! Tower-owned seat items: the retention write path.
//!
//! Ported from AccountRefresh.swift's SystemClaudeSeatKeychain. A seat item is
//! a generic password whose ACL trusts only the running signed build, so a
//! token written here is readable in-process and by nothing else - crucially
//! not by `/usr/bin/security`, which is why this path cannot shell out.
//!
//! A bare unsigned binary fails closed: access creation refuses, no item is
//! written, and the error names why. The dev-loop answer is `codesign -s -`
//! on the built binary, exactly how the Swift ad-hoc CI build works.

use crate::ffi::*;
use base64::Engine;
use std::ffi::CString;

/// Every Tower-owned seat item carries this service prefix; the account is the
/// seat email and the label is the ownership marker.
pub const OWNED_SERVICE_PREFIX: &str = "Tower-seat-";
pub const OWNERSHIP_MARKER: &str = "Tower-owned Claude seat v1";

/// The Swift app's store since its v2 migration: every remembered seat inside
/// one item, account = a tag of the signer that wrote it.
pub const BUNDLE_SERVICE: &str = "Tower-seats-v2";
pub const BUNDLE_LABEL: &str = "Tower-owned Claude seat bundle v2";

pub fn seat_service(email: &str) -> String {
    format!("{OWNED_SERVICE_PREFIX}{email}")
}

fn os_err(op: &str, status: OSStatus) -> String {
    format!("keychain {op} failed ({status})")
}

/// The running binary's own path, resolved through /proc-style self lookup:
/// macOS has no /proc, so use the first argv entry resolved against PATH only
/// as a last resort; the honest source is `_NSGetExecutablePath`.
fn own_binary_path() -> Option<String> {
    extern "C" {
        fn _NSGetExecutablePath(buf: *mut i8, bufsize: *mut u32) -> i32;
    }
    let mut cap: u32 = 1024;
    loop {
        let mut buf = vec![0i8; cap as usize];
        let result = unsafe { _NSGetExecutablePath(buf.as_mut_ptr(), &mut cap) };
        if result == 0 {
            let cstr = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
            let path = cstr.to_string_lossy().into_owned();
            // Started through the `tower` link, this is the link's path. An
            // access list has to name the app itself, not a link that can move.
            return Some(match std::fs::canonicalize(&path) {
                Ok(real) => real.to_string_lossy().into_owned(),
                Err(_) => path,
            });
        }
        if cap as usize > 1 << 20 {
            return None;
        }
    }
}

/// True only when the running binary passes code-signature validation. Mirrors
/// Swift's validateSignedCode: an unsigned dev binary must fail closed, so
/// every write checks this before building the ACL.
pub fn running_signed() -> bool {
    let Some(path) = own_binary_path() else { return false };
    validates_signed_code(&path)
}

/// SecStaticCodeCreateWithPath + CheckValidity on the given binary or bundle.
pub fn validates_signed_code(path: &str) -> bool {
    let Some(cf_path) = cf_string(path) else { return false };
    unsafe {
        let url = CFURLCreateWithFileSystemPath(
            std::ptr::null(),
            cf_path.0 as CFStringRef,
            0,
            0,
        );
        if url.is_null() {
            return false;
        }
        let mut code: SecStaticCodeRef = std::ptr::null();
        let created = SecStaticCodeCreateWithPath(url, 0, &mut code);
        CFRelease(url as CFTypeRef);
        if created != ERR_SEC_SUCCESS || code.is_null() {
            return false;
        }
        let valid = SecStaticCodeCheckValidity(code, 0, std::ptr::null());
        CFRelease(code as CFTypeRef);
        valid == ERR_SEC_SUCCESS
    }
}

/// The access object for a new seat item: a SecAccess trusting only the
/// running binary. Errors are strings because the caller surfaces them as the
/// named refusal `NotRetained` upstream.
pub fn make_access(descriptor: &str) -> Result<CFObject, String> {
    let path = own_binary_path().ok_or_else(|| {
        "keychain access requires resolving the running binary's path".to_string()
    })?;
    if !validates_signed_code(&path) {
        return Err(
            "keychain access requires a signed build; sign the binary (codesign -s -) first"
                .to_string(),
        );
    }
    let c_path = CString::new(path).map_err(|_| "binary path is not representable".to_string())?;
    unsafe {
        let mut app: SecTrustedApplicationRef = std::ptr::null();
        if SecTrustedApplicationCreateFromPath(c_path.as_ptr(), &mut app) != ERR_SEC_SUCCESS
            || app.is_null()
        {
            return Err("keychain trusted application creation failed".to_string());
        }
        let apps = CFArrayCreate(std::ptr::null(), &app as *const _ as *const CFTypeRef, 1, array_callbacks());
        CFRelease(app as CFTypeRef);
        if apps.is_null() {
            return Err("keychain trust list creation failed".to_string());
        }
        let Some(desc) = cf_string(descriptor) else {
            CFRelease(apps as CFTypeRef);
            return Err("access descriptor is not representable".to_string());
        };
        let mut access: SecAccessRef = std::ptr::null();
        let status = SecAccessCreate(desc.0 as CFStringRef, apps, &mut access);
        CFRelease(apps as CFTypeRef);
        if status != ERR_SEC_SUCCESS || access.is_null() {
            return Err(os_err("access creation", status));
        }
        Ok(CFObject(access as CFTypeRef))
    }
}

/// The query vocabulary shared by write, read and delete: class, service,
/// account, label pin the item exactly.
unsafe fn seat_query(service: &str, account: &str, label: &str) -> Option<(CFObject, Vec<CFObject>)> {
    // The temporaries (strings) must outlive the query use, so they are returned
    // alongside the dictionary and dropped after the SecItem call.
    let class = k_sec_class();
    let genp = k_sec_class_generic_password();
    let svc = cf_string(service)?;
    let acct = cf_string(account)?;
    let lbl = cf_string(label)?;
    let svc_key = k_sec_attr_service();
    let acct_key = k_sec_attr_account();
    let lbl_key = k_sec_attr_label();
    let dict = cf_dictionary(&[
        (class as CFTypeRef, genp as CFTypeRef),
        (svc_key as CFTypeRef, svc.0),
        (acct_key as CFTypeRef, acct.0),
        (lbl_key as CFTypeRef, lbl.0),
    ]);
    if dict.0.is_null() {
        return None;
    }
    Some((dict, vec![svc, acct, lbl]))
}

/// Write or update one seat item. Mirrors writeSeat: update first, add with
/// the ACL when the item does not exist, retry the update once on a duplicate
/// race. Returns None on success, the error text otherwise.
pub fn write_seat(service: &str, account: &str, label: &str, data: &[u8]) -> Option<String> {
    forget_cached_scan();
    let seat = SeatRecord {
        service: service.into(),
        account: account.into(),
        label: label.into(),
        data: data.to_vec(),
    };
    with_os(|os| with_dialog(os, false, || os.write(&seat)))
}

/// None means done here, so a name the keychain cannot take must be said.
const UNNAMED: &str = "the keychain cannot take this item's name";

fn write_seat_system(service: &str, account: &str, label: &str, data: &[u8]) -> Option<String> {
    unsafe {
        let Some((query, _keep)) = seat_query(service, account, label) else { return Some(UNNAMED.into()) };
        let payload = cf_data(data);
        let data_key = k_sec_value_data();
        let update = cf_dictionary(&[(data_key as CFTypeRef, payload.0)]);
        let status = SecItemUpdate(query.0 as CFDictionaryRef, update.0 as CFDictionaryRef);
        if status == ERR_SEC_SUCCESS {
            return None;
        }
        if status != ERR_SEC_ITEM_NOT_FOUND {
            return Some(os_err("write", status));
        }
        let access = match make_access(label) {
            Ok(a) => a,
            Err(e) => return Some(e),
        };
        let access_key = k_sec_attr_access();
        // The dictionary retains its keys and values (kCFType callbacks), so
        // these temporaries may drop once the add call returns.
        let (Some(svc), Some(acct), Some(lbl)) = (cf_string(service), cf_string(account), cf_string(label)) else {
            return Some(UNNAMED.into());
        };
        let add = cf_dictionary(&[
            (k_sec_class() as CFTypeRef, k_sec_class_generic_password() as CFTypeRef),
            (k_sec_attr_service() as CFTypeRef, svc.0),
            (k_sec_attr_account() as CFTypeRef, acct.0),
            (k_sec_attr_label() as CFTypeRef, lbl.0),
            (data_key as CFTypeRef, payload.0),
            (access_key as CFTypeRef, access.0),
        ]);
        let add_status = SecItemAdd(add.0 as CFDictionaryRef, std::ptr::null_mut());
        if add_status == ERR_SEC_SUCCESS {
            return None;
        }
        if add_status == ERR_SEC_DUPLICATE_ITEM {
            let retry = SecItemUpdate(query.0 as CFDictionaryRef, update.0 as CFDictionaryRef);
            return if retry == ERR_SEC_SUCCESS { None } else { Some(os_err("write", retry)) };
        }
        Some(os_err("write", add_status))
    }
}

/// Delete one seat item. Missing is success: the fence semantics treat
/// deletion as idempotent.
pub fn remove_seat(service: &str, account: &str, label: &str) -> Option<String> {
    forget_cached_scan();
    with_os(|os| with_dialog(os, false, || os.remove(service, account, label)))
}

fn remove_seat_system(service: &str, account: &str, label: &str) -> Option<String> {
    unsafe {
        let Some((query, _keep)) = seat_query(service, account, label) else { return Some(UNNAMED.into()) };
        let status = SecItemDelete(query.0 as CFDictionaryRef);
        if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
            None
        } else {
            Some(os_err("remove", status))
        }
    }
}

static UNBROKEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Held by work this process must not end in the middle of: from asking for a
/// new token to having it saved, and any change to a seat's item. Short on
/// purpose, one seat at a time, because a stop waits for it.
///
/// Known limit: a SIGKILL, a crash or a power loss between the provider's answer
/// and the save still loses that one token, and that seat needs a sign-in. The
/// provider has spent the old token by then and keeps no copy to ask for. Nothing
/// but the save stands between the two.
pub fn unbroken() -> std::sync::MutexGuard<'static, ()> {
    // A panic in that work already happened; there is nothing left to protect.
    UNBROKEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// One listed seat item's coordinates plus its payload, when the ACL lets this
/// build read it.
#[derive(Clone)]
pub struct SeatRecord {
    pub service: String,
    pub account: String,
    pub label: String,
    pub data: Vec<u8>,
}

/// A seat item that exists but would not read, with the status the read got.
#[derive(Clone)]
pub struct UnreadableSeat {
    pub service: String,
    pub account: String,
    pub status: OSStatus,
}

/// A seat re-trust read but could not make readable for the next poll.
#[derive(Clone, Debug, PartialEq)]
pub struct NotKept {
    pub account: String,
    pub why: NotKeptWhy,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NotKeptWhy {
    /// Written back, and still refused with this status: the item's access list
    /// does not name this app, which Always Allow changes and Allow does not.
    StillRefused(OSStatus),
    /// The write itself was refused, with the keychain's own reason.
    WriteRefused(String),
    /// No item answers any more.
    Gone,
    /// The item reads, with other bytes than the ones written.
    Changed,
}

#[derive(Clone)]
pub struct SeatReadout {
    pub records: Vec<SeatRecord>,
    pub unreadable: Vec<UnreadableSeat>,
    /// Seats the dialog opened whose write-back did not hold, and how. Re-trust
    /// only. `records` has what the keychain holds now: nothing for one that is
    /// gone, the other bytes for one that changed.
    pub not_kept: Vec<NotKept>,
    /// Seats copied from the Swift app's bundle; `tower_refresh::retrust`
    /// fills it once their renewal hold is saved.
    pub adopted: Vec<String>,
    /// Seats in the Swift app's bundles that this build's own items do not
    /// already match, every version found. Re-trust only; nothing is written
    /// by the scan, and the caller decides which version is the newest.
    pub pending: Vec<SeatRecord>,
    /// What of the Swift app's bundles did not read, and why. Re-trust only. Any
    /// entry here means `pending` may lack the live version of any seat.
    pub bundle_errors: Vec<String>,
}

// MARK: Launch cache backoff

/// The vault backoff from AccountRefresh.swift: a failed read counts as the
/// attempt, the next real keychain read waits out the backoff, and a signer
/// refusal (-25308 locked/failed, -25293 not trusted) costs the longer wait
/// because it rarely changes inside a minute while an unlock recovers inside
/// ten. User-initiated retrust reads bypass the cache entirely: the panel
/// button must always reach the keychain, or Always Allow never appears.
const READ_RETRY_BACKOFF: f64 = 60.0;
const SIGNER_REFUSAL_RETRY_BACKOFF: f64 = 600.0;

struct CacheEntry {
    attempted_at_unix: f64,
    outcome: Result<SeatReadout, String>,
    refusal_only: bool,
}

static LAUNCH_CACHE: std::sync::Mutex<Option<CacheEntry>> = std::sync::Mutex::new(None);

/// A write or removal changes what a scan would find, so the cached one goes.
fn forget_cached_scan() {
    if let Ok(mut cache) = LAUNCH_CACHE.lock() {
        *cache = None;
    }
}

fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn is_signer_refusal(outcome: &Result<SeatReadout, String>) -> bool {
    match outcome {
        Err(e) => e.contains("-25308") || e.contains("-25293"),
        Ok(_) => false,
    }
}

/// Read the retained seats with the vault's backoff semantics. Silent scans
/// inside the backoff answer from the launch cache instead of touching the
/// keychain again; interaction reads always go through.
pub fn read_seats(interaction: bool) -> Result<SeatReadout, String> {
    if !interaction {
        if let Ok(cache) = LAUNCH_CACHE.lock() {
            if let Some(entry) = cache.as_ref() {
                let wait = if entry.refusal_only { SIGNER_REFUSAL_RETRY_BACKOFF } else { READ_RETRY_BACKOFF };
                if unix_now() - entry.attempted_at_unix < wait {
                    return entry.outcome.clone();
                }
            }
        }
    }
    let outcome = scan_seats(interaction);
    let refusal = is_signer_refusal(&outcome);
    if let Ok(mut cache) = LAUNCH_CACHE.lock() {
        *cache = Some(CacheEntry {
            attempted_at_unix: unix_now(),
            outcome: outcome.clone(),
            refusal_only: refusal,
        });
    }
    outcome
}

/// Never reuse a cached token for renewal. The caller holds the seat lock
/// and persists only the refused item identifiers and their OS status.
pub fn scan_retained(
    interaction: bool,
    paused: &mut std::collections::HashMap<String, i32>,
) -> Result<SeatReadout, String> {
    with_os(|os| scan_with_pauses(interaction, os, paused))
}

fn pause_key(row: &ListedRow) -> String {
    crate::sha256_hex(&format!("{}\0{}", row.service, row.account))
}

/// Only a paused Tower-owned item is eligible. Never enumerate the other
/// accounts or import a Swift bundle for an individual row click.
pub fn retrust_one(
    account: &str,
    paused: &mut std::collections::HashMap<String, i32>,
) -> Result<(), &'static str> {
    let row = ListedRow {
        account: account.into(),
        service: seat_service(account),
        label: OWNERSHIP_MARKER.into(),
    };
    let key = pause_key(&row);
    if account.is_empty() || !paused.contains_key(&key) {
        return Err("This account changed. Refresh to check it again.");
    }
    with_os(|io| {
        if !io.unlocked() {
            return Err("Unlock the Keychain and try again.");
        }
        // Permissions may already have changed. Ask at most once, then
        // require the same silent verification as the full Re-trust.
        let mut not_kept = Vec::new();
        let read = match with_dialog(io, false, || io.read(&row)) {
            Err(_) if io.unlocked() => read_and_keep(&row, io, &mut not_kept),
            other => other,
        };
        match read {
            Ok(None) => Err("This saved login is gone. Refresh to check it again."),
            Err(_) => Err("Access was not granted. This account is still paused."),
            Ok(Some(_)) if !not_kept.is_empty() => Err("Access did not persist. Try Re-trust again."),
            Ok(Some(_)) => {
                paused.remove(&key);
                Ok(())
            }
        }
    })
}

#[cfg(test)]
mod backoff_tests {
    use super::*;

    #[test]
    fn refusal_detection_matches_the_two_signer_statuses() {
        assert!(is_signer_refusal(&Err("list failed (-25308)".to_string())));
        assert!(is_signer_refusal(&Err("list failed (-25293)".to_string())));
        assert!(!is_signer_refusal(&Err("list failed (-50)".to_string())));
        assert!(!is_signer_refusal(&Ok(SeatReadout { records: vec![], unreadable: vec![], not_kept: vec![], adopted: vec![], pending: vec![], bundle_errors: vec![] })));
    }
}

/// The raw keychain scan: list every Tower-owned seat item, then read each
/// payload one at a time. Listing and reading are separate calls because
/// macOS 26 rejects kSecMatchLimitAll combined with kSecReturnData with
/// errSecParam even when nothing matches (measured in the Swift app,
/// 2026-09-13). A denied read is reported per item, never as a failure of
/// the whole scan. `interaction` true maps to the operator's explicit
/// re-trust: the one read that may show the Keychain dialog. Background scans
/// always pass false. Callers almost always want read_seats, which applies
/// the vault backoff.
fn scan_seats(interaction: bool) -> Result<SeatReadout, String> {
    with_os(|os| scan_with(interaction, os))
}

/// Copy one seat from the Swift bundle into this build's own item.
pub fn copy_seat(seat: &SeatRecord) -> Option<String> {
    write_seat(&seat.service, &seat.account, &seat.label, &seat.data)
}

/// The keychain calls one scan makes. A trait so the whole scan, the flag it
/// passes on included, runs in a test against an invented keychain.
/// The operating system calls behind every seat read, copy and removal. A
/// trait so a test can run the public functions against an invented keychain
/// (the `fake-keychain` feature); a normal build has only the real one.
pub trait SeatOs {
    fn unlocked(&self) -> bool { true }
    /// The dialog gate is process-wide, so every scan pins it both ways: a
    /// background scan must never raise the dialog, and the operator's
    /// re-trust must be able to even if a scan ran earlier in this process.
    fn allow_dialog(&self, allowed: bool);
    fn list(&self, label: &str) -> Result<Vec<ListedRow>, String>;
    fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, OSStatus>;
    fn write(&self, seat: &SeatRecord) -> Option<String>;
    fn remove(&self, service: &str, account: &str, label: &str) -> Option<String>;
}

struct SystemKeychain;

// macOS shares the interaction flag across this process. The seat file lock
// does not cover Cursor. Hold this mutex from the flag change through the
// operation, never while acquiring the seat or renewal lock.
static DIALOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_dialog<T>(io: &dyn SeatOs, allowed: bool, operation: impl FnOnce() -> T) -> T {
    struct Silence<'a>(&'a dyn SeatOs);
    impl Drop for Silence<'_> {
        fn drop(&mut self) {
            self.0.allow_dialog(false);
        }
    }

    let _lock = DIALOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Reset before releasing the mutex, including if the operation unwinds.
    let _reset = if allowed { Some(Silence(io)) } else { None };
    io.allow_dialog(allowed);
    operation()
}

pub fn unlocked() -> bool {
    with_os(|os| os.unlocked())
}

#[cfg(feature = "fake-keychain")]
thread_local! {
    static FAKE_OS: std::cell::RefCell<Option<std::rc::Rc<dyn SeatOs>>> = const { std::cell::RefCell::new(None) };
}

/// The keychain this thread's seat calls go to: the real one, unless a test
/// installed a fake.
fn with_os<T>(work: impl FnOnce(&dyn SeatOs) -> T) -> T {
    #[cfg(feature = "fake-keychain")]
    if let Some(fake) = FAKE_OS.with(|f| f.borrow().clone()) {
        return work(&*fake);
    }
    work(&SystemKeychain)
}

/// Test support: an in-memory keychain of seat items, installed for the
/// current thread until the returned guard drops.
#[cfg(feature = "fake-keychain")]
pub mod fake {
    use super::*;

    #[derive(Default)]
    pub struct MemoryKeychain {
        pub items: std::cell::RefCell<Vec<SeatRecord>>,
    }

    impl SeatOs for MemoryKeychain {
        fn allow_dialog(&self, _allowed: bool) {}
        fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> {
            Ok(self
                .items
                .borrow()
                .iter()
                .filter(|i| i.label == label)
                .map(|i| ListedRow { service: i.service.clone(), account: i.account.clone(), label: i.label.clone() })
                .collect())
        }
        fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, OSStatus> {
            Ok(self
                .items
                .borrow()
                .iter()
                .find(|i| i.service == row.service && i.account == row.account && i.label == row.label)
                .map(|i| i.data.clone()))
        }
        fn write(&self, seat: &SeatRecord) -> Option<String> {
            let mut items = self.items.borrow_mut();
            items.retain(|i| !(i.service == seat.service && i.account == seat.account && i.label == seat.label));
            items.push(seat.clone());
            None
        }
        fn remove(&self, service: &str, account: &str, label: &str) -> Option<String> {
            self.items
                .borrow_mut()
                .retain(|i| !(i.service == service && i.account == account && i.label == label));
            None
        }
    }

    /// The scan cache is process-wide and tests run on threads: one test at a
    /// time has a keychain installed, and it starts with no cached scan.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub struct Installed {
        _turn: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            FAKE_OS.with(|f| *f.borrow_mut() = None);
            forget_cached_scan();
        }
    }

    pub fn install(os: std::rc::Rc<dyn SeatOs>) -> Installed {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        FAKE_OS.with(|f| *f.borrow_mut() = Some(os));
        forget_cached_scan();
        Installed { _turn: turn }
    }
}

impl SeatOs for SystemKeychain {
    fn unlocked(&self) -> bool {
        let mut status = 0;
        // SecKeychain.h defines kSecUnlockStateStatus as bit zero.
        unsafe { SecKeychainGetStatus(std::ptr::null(), &mut status) == ERR_SEC_SUCCESS && status & 1 != 0 }
    }
    fn write(&self, seat: &SeatRecord) -> Option<String> {
        write_seat_system(&seat.service, &seat.account, &seat.label, &seat.data)
    }
    fn remove(&self, service: &str, account: &str, label: &str) -> Option<String> {
        remove_seat_system(service, account, label)
    }
    fn allow_dialog(&self, allowed: bool) {
        unsafe { SecKeychainSetUserInteractionAllowed(u8::from(allowed)) };
    }
    fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> {
        unsafe { list_by_label(label) }
    }
    fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, OSStatus> {
        unsafe { read_one(&row.service, &row.account, &row.label) }
    }
}

fn scan_with(interaction: bool, io: &dyn SeatOs) -> Result<SeatReadout, String> {
    scan_with_pauses(interaction, io, &mut Default::default())
}

fn scan_with_pauses(
    interaction: bool,
    io: &dyn SeatOs,
    paused: &mut std::collections::HashMap<String, i32>,
) -> Result<SeatReadout, String> {
    let mut readout = SeatReadout { records: vec![], unreadable: vec![], not_kept: vec![], adopted: vec![], pending: vec![], bundle_errors: vec![] };
    if !io.unlocked() {
        return Err("Unlock the Keychain to check remembered accounts.".into());
    }
    let rows = with_dialog(io, false, || io.list(OWNERSHIP_MARKER))?;
    if interaction {
        paused.clear();
    }
    for row in rows {
        let key = pause_key(&row);
        // Still report a skipped item so its row keeps the recovery action.
        // Only listing metadata is allowed before checking this gate.
        let mut read = paused.get(&key).map_or_else(|| with_dialog(io, false, || io.read(&row)), |&status| Err(status));
        if let Err(status) = read {
            if interaction {
                let before = readout.not_kept.len();
                read = read_and_keep(&row, io, &mut readout.not_kept);
                // A one-time Allow may return bytes even though the follow-up
                // silent read failed. It must not restart automatic attempts.
                if io.unlocked() && matches!(
                    readout.not_kept.get(before).map(|n| &n.why),
                    Some(NotKeptWhy::StillRefused(_) | NotKeptWhy::WriteRefused(_))
                ) {
                    paused.insert(key.clone(), status);
                }
            }
            if let Err(code) = read {
                if !io.unlocked() {
                    return Err("Keychain locked during refresh.".into());
                }
                paused.insert(key, code);
            }
        }
        match read {
            Ok(Some(data)) => readout.records.push(SeatRecord {
                service: row.service,
                account: row.account,
                label: row.label,
                data,
            }),
            Ok(None) => {}
            Err(status) => readout.unreadable.push(UnreadableSeat {
                service: row.service,
                account: row.account,
                status,
            }),
        }
    }
    Ok(finish_scan(readout, interaction, || with_dialog(io, true, || read_bundles(io))))
}

/// The operator's read of one seat this build cannot open, made to last.
///
/// macOS pins an item to the exact build that last wrote it (a `cdhash` in its
/// partition list, for a signer with no Apple team), so after every install each
/// seat refuses the new build, the same signing identity or not. Allow in the
/// dialog lets one read through and the next poll is refused again. Writing the
/// seat back unchanged pins it to this build, so one Allow is enough.
///
/// What a write does not change is the list of apps the item trusts. An item an
/// ad hoc build made names that build alone; only Always Allow adds this one.
/// The silent read at the end finds those, and `not_kept` names them.
fn read_and_keep(row: &ListedRow, io: &dyn SeatOs, not_kept: &mut Vec<NotKept>) -> Result<Option<Vec<u8>>, OSStatus> {
    let read = with_dialog(io, true, || io.read(row));
    let Ok(Some(data)) = read else { return read };
    let (now, kept) = keep(row, data, io);
    if let Err(why) = kept {
        not_kept.push(NotKept { account: row.account.clone(), why });
    }
    Ok(now)
}

/// Write one seat back unchanged, and prove the next silent read gives the same
/// bytes. Gives back the bytes to go on with: what the item holds now, so an
/// older copy is never used over a newer one, or over no item at all.
fn keep(row: &ListedRow, data: Vec<u8>, io: &dyn SeatOs) -> (Option<Vec<u8>>, Result<(), NotKeptWhy>) {
    // From the write to the end of its check, and not while the dialog is open: a
    // stop waits for this, and must not wait for the person.
    let _unbroken = unbroken();
    with_dialog(io, false, || write_and_verify(row, data, io))
}

fn write_and_verify(row: &ListedRow, data: Vec<u8>, io: &dyn SeatOs) -> (Option<Vec<u8>>, Result<(), NotKeptWhy>) {
    // The label alone does not make an item a seat: only one named after its own
    // account is written, the rule the Swift bundle's entries follow too.
    let refused = if row.service == seat_service(&row.account) {
        io.write(&SeatRecord {
            service: row.service.clone(),
            account: row.account.clone(),
            label: row.label.clone(),
            data: data.clone(),
        })
    } else {
        None
    };
    match io.read(row) {
        Ok(Some(back)) if back == data => (Some(data), Ok(())),
        Ok(None) => (None, Err(NotKeptWhy::Gone)),
        Ok(Some(other)) => (Some(other), Err(NotKeptWhy::Changed)),
        Err(status) => (Some(data), Err(refused.map_or(NotKeptWhy::StillRefused(status), NotKeptWhy::WriteRefused))),
    }
}

/// The last step of every scan: only the operator's re-trust copies the
/// Swift app's seats, a background scan never reads its bundle.
fn finish_scan(
    mut readout: SeatReadout,
    interaction: bool,
    bundles: impl FnOnce() -> (Vec<Vec<u8>>, Vec<String>),
) -> SeatReadout {
    if !interaction {
        return readout;
    }
    let (bundles, errors) = bundles();
    readout.bundle_errors = errors;
    for bundle in bundles {
        let seats = bundled_seats(&bundle).unwrap_or_else(|e| {
            readout.bundle_errors.push(e);
            vec![]
        });
        for seat in seats {
            let listed = |p: &SeatRecord| p.account.eq_ignore_ascii_case(&seat.account) && p.data == seat.data;
            if !readout.pending.iter().any(listed) {
                readout.pending.push(seat);
            }
        }
    }
    readout
}

/// Every Swift bundle the keychain lets this read open. The bundle itself is
/// never written or deleted: its access list must keep naming the Swift app
/// alone, or that app ignores its own bundle and a switch back has no seats.
/// A refused bundle is an error, not a row: its account is a signer tag, so a row
/// would be a seat that does not exist, but it may hold the live version of one.
///
/// A copied seat shares its refresh token with the Swift app, so the caller
/// holds its renewal until the operator makes the switch final.
fn read_bundles(io: &dyn SeatOs) -> (Vec<Vec<u8>>, Vec<String>) {
    let rows = match io.list(BUNDLE_LABEL) {
        Ok(rows) => rows,
        Err(e) => return (vec![], vec![e]),
    };
    let (mut bundles, mut errors) = (vec![], vec![]);
    for row in rows.iter().filter(|r| r.service == BUNDLE_SERVICE) {
        match io.read(row) {
            Ok(data) => bundles.extend(data),
            Err(status) => errors.push(os_err("read", status)),
        }
    }
    (bundles, errors)
}

/// What a silent read of each Swift bundle answers: None when it opened, else the
/// status. No dialog and no account, for telling the person what Re-trust will meet.
pub fn bundle_statuses() -> Result<Vec<Option<OSStatus>>, String> {
    with_os(statuses_with)
}

fn statuses_with(os: &dyn SeatOs) -> Result<Vec<Option<OSStatus>>, String> {
    with_dialog(os, false, || {
        let rows = os.list(BUNDLE_LABEL)?;
        Ok(rows.iter().filter(|r| r.service == BUNDLE_SERVICE).map(|r| os.read(r).err()).collect())
    })
}

/// The bundle's seats, every one: also those this build already holds byte for
/// byte, because another bundle may disagree, and those whose own item it cannot
/// read, because the caller has to say that they were not replaced. The
/// ownership rule is the Swift app's: label v1, and a service pinned to the
/// account. Err when any part of it is malformed.
fn bundled_seats(bundle: &[u8]) -> Result<Vec<SeatRecord>, String> {
    #[derive(serde::Deserialize)]
    struct Entry {
        service: String,
        account: String,
        label: String,
        data: String,
    }
    // Not the parser's own words: they can quote the data.
    let entries: Vec<Entry> = serde_json::from_slice(bundle).map_err(|_| "a bundle is malformed")?;
    entries
        .into_iter()
        .filter(|e| e.label == OWNERSHIP_MARKER && e.service == seat_service(&e.account))
        .map(|e| {
            let data = base64::engine::general_purpose::STANDARD
                .decode(&e.data)
                .map_err(|_| "an entry in a bundle is malformed")?;
            Ok(SeatRecord { service: e.service, account: e.account, label: e.label, data })
        })
        .collect()
}

/// An item's coordinates, never its payload: listing needs no access to the
/// data, so it answers for items another signer wrote too.
pub struct ListedRow {
    pub service: String,
    pub account: String,
    pub label: String,
}

unsafe fn list_by_label(wanted: &str) -> Result<Vec<ListedRow>, String> {
    let label = cf_string(wanted).ok_or("label string")?;
    let limit_all = k_sec_match_limit_all();
    let listing = cf_dictionary(&[
        (k_sec_class() as CFTypeRef, k_sec_class_generic_password() as CFTypeRef),
        (k_sec_attr_label() as CFTypeRef, label.0),
        (k_sec_match_limit() as CFTypeRef, limit_all as CFTypeRef),
        (k_sec_return_attributes() as CFTypeRef, k_cf_boolean_true()),
    ]);
    let mut listed: CFTypeRef = std::ptr::null();
    let status = SecItemCopyMatching(listing.0 as CFDictionaryRef, &mut listed);
    if status == ERR_SEC_ITEM_NOT_FOUND {
        return Ok(vec![]);
    }
    if status != ERR_SEC_SUCCESS || listed.is_null() {
        return Err(os_err("list", status));
    }
    let list = CFObject(listed);
    let mut rows = Vec::new();
    for i in 0..CFArrayGetCount(list.0 as CFArrayRef) {
        let row = CFArrayGetValueAtIndex(list.0 as CFArrayRef, i);
        if row.is_null() {
            continue;
        }
        let Some(service) = dict_string(row, k_sec_attr_service()) else { continue };
        let Some(account) = dict_string(row, k_sec_attr_account()) else { continue };
        let label = dict_string(row, k_sec_attr_label()).unwrap_or_default();
        rows.push(ListedRow { service, account, label });
    }
    Ok(rows)
}

/// Extract a CFString value from a CFDictionary row returned by the listing.
unsafe fn dict_string(row: CFTypeRef, key: CFStringRef) -> Option<String> {
    extern "C" {
        fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    }
    let v = CFDictionaryGetValue(row, key as CFTypeRef);
    if v.is_null() {
        return None;
    }
    string_from_cf(v as CFStringRef)
}

/// Read one item's payload: match limit one, return data. Ok(None) means the
/// item vanished between listing and read.
unsafe fn read_one(service: &str, account: &str, label: &str) -> Result<Option<Vec<u8>>, OSStatus> {
    let one = k_sec_match_limit_one();
    let true_val = k_cf_boolean_true();
    let svc = cf_string(service).ok_or(ERR_SEC_ITEM_NOT_FOUND)?;
    let acct = cf_string(account).ok_or(ERR_SEC_ITEM_NOT_FOUND)?;
    let lbl = cf_string(label).ok_or(ERR_SEC_ITEM_NOT_FOUND)?;
    let q = cf_dictionary(&[
        (k_sec_class() as CFTypeRef, k_sec_class_generic_password() as CFTypeRef),
        (k_sec_attr_service() as CFTypeRef, svc.0),
        (k_sec_attr_account() as CFTypeRef, acct.0),
        (k_sec_attr_label() as CFTypeRef, lbl.0),
        (k_sec_match_limit() as CFTypeRef, one as CFTypeRef),
        (k_sec_return_data() as CFTypeRef, true_val),
    ]);
    let mut item: CFTypeRef = std::ptr::null();
    let status = SecItemCopyMatching(q.0 as CFDictionaryRef, &mut item);
    if status == ERR_SEC_ITEM_NOT_FOUND {
        return Ok(None);
    }
    if status != ERR_SEC_SUCCESS {
        return Err(status);
    }
    if item.is_null() {
        return Ok(None);
    }
    let obj = CFObject(item);
    let len = CFDataGetLength(obj.0 as CFDataRef);
    let ptr = CFDataGetBytePtr(obj.0 as CFDataRef);
    if ptr.is_null() || len <= 0 {
        return Ok(None);
    }
    let bytes = std::slice::from_raw_parts(ptr, len as usize).to_vec();
    Ok(Some(bytes))
}

// Both Cursor queries run outside the seat file lock. Neither may inherit
// permission from a simultaneous Claude click.
fn cursor_query<T>(io: &dyn SeatOs, query: impl FnOnce() -> T) -> T {
    with_dialog(io, false, query)
}

/// Fetch only the Cursor item's modification date. Looking at metadata
/// must not attempt a payload read or show a dialog while it is paused.
pub fn owned_item_date(service: &str, account: &str) -> Result<Option<f64>, OSStatus> {
    cursor_query(&SystemKeychain, || unsafe {
        let svc = cf_string(service).ok_or(-50)?;
        let acct = cf_string(account).ok_or(-50)?;
        let q = cf_dictionary(&[
            (k_sec_class(), k_sec_class_generic_password()),
            (k_sec_attr_service(), svc.0),
            (k_sec_attr_account(), acct.0),
            (k_sec_match_limit(), k_sec_match_limit_one()),
            (k_sec_return_attributes(), k_cf_boolean_true()),
        ]);
        let mut item = std::ptr::null();
        let status = SecItemCopyMatching(q.0, &mut item);
        if status != ERR_SEC_SUCCESS { return Err(status); }
        if item.is_null() { return Ok(None); }
        let obj = CFObject(item);
        let date = CFDictionaryGetValue(obj.0, k_sec_attr_modification_date());
        Ok((!date.is_null() && CFGetTypeID(date) == CFDateGetTypeID())
            .then(|| CFDateGetAbsoluteTime(date)))
    })
}

/// Keep absence distinct from a denied Cursor sign-in read.
pub fn read_owned_item(service: &str, account: &str) -> Result<Option<Vec<u8>>, OSStatus> {
    cursor_query(&SystemKeychain, || unsafe {
        let svc = cf_string(service).ok_or(-50)?;
        let acct = cf_string(account).ok_or(-50)?;
        let one = k_sec_match_limit_one();
        let true_val = k_cf_boolean_true();
        let q = cf_dictionary(&[
            (k_sec_class() as CFTypeRef, k_sec_class_generic_password() as CFTypeRef),
            (k_sec_attr_service() as CFTypeRef, svc.0),
            (k_sec_attr_account() as CFTypeRef, acct.0),
            (k_sec_match_limit() as CFTypeRef, one as CFTypeRef),
            (k_sec_return_data() as CFTypeRef, true_val),
        ]);
        let mut item: CFTypeRef = std::ptr::null();
        let status = SecItemCopyMatching(q.0 as CFDictionaryRef, &mut item);
        if status != ERR_SEC_SUCCESS && status != ERR_SEC_ITEM_NOT_FOUND {
            return Err(status);
        }
        if status == ERR_SEC_ITEM_NOT_FOUND || item.is_null() {
            return Ok(None);
        }
        let obj = CFObject(item);
        let len = CFDataGetLength(obj.0 as CFDataRef);
        let ptr = CFDataGetBytePtr(obj.0 as CFDataRef);
        if ptr.is_null() || len <= 0 {
            return Ok(None);
        }
        Ok(Some(std::slice::from_raw_parts(ptr, len as usize).to_vec()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_dev_binary_fails_closed() {
        // cargo test binaries are unsigned ad-hoc-less artifacts: access
        // creation must refuse with the named reason rather than write an
        // item anyone could read. On a signed build host this test still
        // passes because make_access is only exercised for its error text
        // when unsigned.
        if !running_signed() {
            let err = make_access(OWNERSHIP_MARKER).unwrap_err();
            assert!(err.contains("signed"), "fail-closed reason: {err}");
        }
    }

    #[test]
    fn a_bundle_gives_every_owned_seat() {
        let entry = |account: &str, service: String, label: &str| {
            serde_json::json!({"service": service, "account": account, "label": label, "data": "cGF5bG9hZA=="})
        };
        let bundle = serde_json::to_vec(&serde_json::json!([
            entry("new@example.com", seat_service("new@example.com"), OWNERSHIP_MARKER),
            entry("held@example.com", seat_service("held@example.com"), OWNERSHIP_MARKER),
            entry("same@example.com", seat_service("same@example.com"), OWNERSHIP_MARKER),
            entry("locked@example.com", seat_service("locked@example.com"), OWNERSHIP_MARKER),
            entry("posing@example.com", "Some-other-item".to_string(), OWNERSHIP_MARKER),
            entry("foreign@example.com", seat_service("foreign@example.com"), "not ours"),
        ]))
        .unwrap();
        let own = |account: &str, data: &[u8]| SeatRecord {
            service: seat_service(account),
            account: account.to_string(),
            label: OWNERSHIP_MARKER.to_string(),
            data: data.to_vec(),
        };
        let readout = SeatReadout {
            records: vec![own("held@example.com", b"another version"), own("same@example.com", b"payload")],
            unreadable: vec![UnreadableSeat {
                service: seat_service("locked@example.com"),
                account: "locked@example.com".to_string(),
                status: -25308,
            }],
            not_kept: vec![],
            adopted: vec![],
            pending: vec![],
            bundle_errors: vec![],
        };
        let accounts = |seats: &[SeatRecord]| seats.iter().map(|s| s.account.clone()).collect::<Vec<_>>();
        let expected = vec!["new@example.com", "held@example.com", "same@example.com", "locked@example.com"];
        assert_eq!(accounts(&bundled_seats(&bundle).unwrap()), expected, "posing and foreign stay out");

        // A background scan never opens the bundle; re-trust lists the seat
        // as pending and writes nothing itself.
        let quiet = finish_scan(readout.clone(), false, || panic!("background read a bundle"));
        assert!(quiet.pending.is_empty());
        let retrust = finish_scan(readout.clone(), true, || (vec![bundle.clone(), bundle.clone()], vec![]));
        assert_eq!(accounts(&retrust.pending), expected, "one version in two bundles is listed once");
        assert!(retrust.adopted.is_empty() && retrust.records.len() == 2);
    }

    /// An invented keychain: one seat of this build, one Swift bundle.
    struct FakeKeychain {
        bundle: Vec<u8>,
        dialog: std::cell::Cell<Option<bool>>,
    }

    impl SeatOs for FakeKeychain {
        fn write(&self, _seat: &SeatRecord) -> Option<String> {
            panic!("a scan wrote")
        }
        fn remove(&self, _service: &str, _account: &str, _label: &str) -> Option<String> {
            panic!("a scan removed")
        }
        fn allow_dialog(&self, allowed: bool) {
            self.dialog.set(Some(allowed));
        }
        fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> {
            let row = |service: String, account: &str| ListedRow { service, account: account.into(), label: label.into() };
            Ok(match label {
                OWNERSHIP_MARKER => vec![row(seat_service("held@example.com"), "held@example.com")],
                BUNDLE_LABEL => vec![row(BUNDLE_SERVICE.into(), "signer-tag")],
                _ => vec![],
            })
        }
        fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, OSStatus> {
            Ok(Some(if row.service == BUNDLE_SERVICE { self.bundle.clone() } else { b"own".to_vec() }))
        }
    }

    #[test]
    fn cursor_and_retrust_share_the_dialog_lock() {
        use std::sync::{atomic::{AtomicBool, Ordering}, Barrier, TryLockError};

        struct SharedKeychain {
            dialog: AtomicBool,
            inside_read: Barrier,
            probed: Barrier,
        }
        impl SeatOs for SharedKeychain {
            fn allow_dialog(&self, allowed: bool) { self.dialog.store(allowed, Ordering::SeqCst); }
            fn list(&self, _: &str) -> Result<Vec<ListedRow>, String> { unreachable!() }
            fn write(&self, _: &SeatRecord) -> Option<String> { unreachable!() }
            fn remove(&self, _: &str, _: &str, _: &str) -> Option<String> { unreachable!() }
            fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, OSStatus> {
                if row.service != "cursor" {
                    self.inside_read.wait();
                    self.probed.wait();
                }
                assert_eq!(self.dialog.load(Ordering::SeqCst), row.service != "cursor");
                assert!(matches!(DIALOG_LOCK.try_lock(), Err(TryLockError::WouldBlock)));
                Err(-25293)
            }
        }
        let io = SharedKeychain {
            dialog: AtomicBool::new(false),
            inside_read: Barrier::new(2),
            probed: Barrier::new(2),
        };
        let row = |service: &str| ListedRow {
            service: service.into(), account: "demo@example.invalid".into(), label: OWNERSHIP_MARKER.into(),
        };
        std::thread::scope(|scope| {
            let cursor = scope.spawn(|| {
                io.inside_read.wait();
                // Probe at a known point inside the click, without sleeping
                // or waiting for a blocked read to finish.
                let busy = matches!(DIALOG_LOCK.try_lock(), Err(TryLockError::WouldBlock));
                io.probed.wait();
                assert!(busy);
                cursor_query(&io, || io.read(&row("cursor")))
            });
            // Both Re-trust paths use this interactive operation.
            assert_eq!(read_and_keep(&row("claude"), &io, &mut vec![]), Err(-25293));
            assert_eq!(cursor.join().unwrap(), Err(-25293));
        });
        assert!(!io.dialog.load(Ordering::SeqCst));
    }

    #[test]
    fn the_outlook_for_retrust_shows_no_dialog() {
        let io = FakeKeychain { bundle: vec![], dialog: Default::default() };
        assert_eq!(statuses_with(&io).unwrap(), [None]);
        assert_eq!(io.dialog.get(), Some(false));
    }

    #[test]
    fn the_whole_scan_copies_only_on_retrust() {
        let bundle = serde_json::to_vec(&serde_json::json!([
            {"service": seat_service("new@example.com"), "account": "new@example.com",
             "label": OWNERSHIP_MARKER, "data": "cGF5bG9hZA=="},
        ]))
        .unwrap();
        let io = FakeKeychain { bundle, dialog: Default::default() };
        let quiet = scan_with(false, &io).unwrap();
        assert_eq!(io.dialog.get(), Some(false), "a background scan shuts the dialog off");
        assert!(quiet.pending.is_empty(), "a background scan copies nothing");
        let retrust = scan_with(true, &io).unwrap();
        assert_eq!(io.dialog.get(), Some(false), "re-trust shuts it off when it ends");
        assert_eq!(retrust.pending.iter().map(|p| p.account.as_str()).collect::<Vec<_>>(), vec!["new@example.com"]);
        assert_eq!(retrust.records.len(), 1, "a pending seat is not a record until it is copied");
    }

    /// macOS as measured with two builds of one signer: a build reads an item silently only when
    /// the item is pinned to it (`pinned`) and its access list names it
    /// (`named`). Writing an item pins it to the writer and changes no list. The
    /// dialog's plain Allow lets one read through and records nothing.
    struct PinnedKeychain {
        locked: bool,
        accounts: Vec<&'static str>,
        named: Vec<&'static str>,
        pinned: std::cell::RefCell<Vec<String>>,
        dialog: std::cell::Cell<bool>,
        asked: std::cell::RefCell<Vec<String>>,
        fault: Fault,
    }

    /// What goes wrong with every write.
    #[derive(PartialEq)]
    enum Fault {
        None,
        Refused,
        Gone,
        RefusedAndGone,
        OtherBytes,
    }

    impl SeatOs for PinnedKeychain {
        fn unlocked(&self) -> bool { !self.locked }
        fn allow_dialog(&self, allowed: bool) {
            self.dialog.set(allowed);
        }
        fn list(&self, label: &str) -> Result<Vec<ListedRow>, String> {
            let row = |a: &&str| ListedRow { service: seat_service(a), account: a.to_string(), label: label.into() };
            Ok(if label == OWNERSHIP_MARKER { self.accounts.iter().map(row).collect() } else { vec![] })
        }
        fn read(&self, row: &ListedRow) -> Result<Option<Vec<u8>>, OSStatus> {
            let written = self.pinned.borrow().contains(&row.account);
            match self.fault {
                Fault::Gone | Fault::RefusedAndGone if written => return Ok(None),
                Fault::OtherBytes if written => return Ok(Some(b"other".to_vec())),
                _ => {}
            }
            let silent = self.named.contains(&row.account.as_str()) && written;
            if !silent && !self.dialog.get() {
                return Err(-25293);
            }
            if !silent {
                self.asked.borrow_mut().push(row.account.clone());
            }
            Ok(Some(row.account.clone().into_bytes()))
        }
        fn write(&self, seat: &SeatRecord) -> Option<String> {
            assert_eq!(seat.data, seat.account.as_bytes(), "the seat goes back unchanged");
            assert!(!self.dialog.get(), "a write never raises the dialog");
            if self.fault == Fault::RefusedAndGone {
                self.pinned.borrow_mut().push(seat.account.clone());
            }
            if matches!(self.fault, Fault::Refused | Fault::RefusedAndGone) {
                return Some("keychain write failed (-25308)".into());
            }
            self.pinned.borrow_mut().push(seat.account.clone());
            None
        }
        fn remove(&self, _service: &str, _account: &str, _label: &str) -> Option<String> {
            panic!("a scan removed")
        }
    }

    fn after_an_install(named: Vec<&'static str>) -> PinnedKeychain {
        PinnedKeychain {
            locked: false,
            accounts: vec!["a@example.com", "b@example.com"],
            named,
            pinned: Default::default(),
            dialog: Default::default(),
            asked: Default::default(),
            fault: Fault::None,
        }
    }

    /// After an install every seat is pinned to the old build. One Re-trust,
    /// answered with a plain Allow, has to be enough.
    #[test]
    fn one_retrust_keeps_every_seat_readable() {
        let io = after_an_install(vec!["a@example.com", "b@example.com"]);
        assert_eq!(scan_with(false, &io).unwrap().unreadable.len(), 2);
        assert_eq!(scan_with(true, &io).unwrap().records.len(), 2);
        let next = scan_with(false, &io).unwrap();
        assert_eq!((next.records.len(), next.unreadable.len()), (2, 0), "the next poll reads them all");
        scan_with(true, &io).unwrap();
        assert_eq!(io.asked.borrow().len(), 2, "one dialog per seat, and none once it reads");
    }

    /// An ad hoc build made the item, so its list names that build alone and a
    /// plain Allow cannot last. Re-trust has to name the seat.
    #[test]
    fn a_locked_scan_never_pauses_unrelated_items() {
        let mut io = after_an_install(vec![]);
        io.locked = true;
        let mut paused = std::collections::HashMap::new();
        assert!(scan_with_pauses(false, &io, &mut paused).is_err());
        assert!(paused.is_empty());
        io.locked = false;
        assert_eq!(scan_with_pauses(false, &io, &mut paused).unwrap().unreadable.len(), 2);
        assert_eq!(paused.len(), 2);
    }

    #[test]
    fn one_time_permission_does_not_resume_automatic_reads() {
        let io = after_an_install(vec!["a@example.com"]);
        let mut paused = Default::default();
        let once = scan_with_pauses(true, &io, &mut paused).unwrap();
        assert_eq!(once.not_kept.len(), 1);
        assert_eq!(paused.len(), 1);
        // Even if the OS would now allow the read, only a new click may retry it.
        let mut io = io;
        io.named.push("b@example.com");
        let poll = scan_with_pauses(false, &io, &mut paused).unwrap();
        assert_eq!(poll.records.len(), 1);
        assert_eq!(poll.unreadable[0].account, "b@example.com");
        assert_eq!(scan_with_pauses(true, &io, &mut paused).unwrap().records.len(), 2);
        assert!(paused.is_empty());
    }

    #[test]
    fn a_seat_that_opened_once_only_is_named() {
        let io = after_an_install(vec!["a@example.com"]);
        let readout = scan_with(true, &io).unwrap();
        assert_eq!(readout.records.len(), 2, "this read still counts");
        assert_eq!(
            readout.not_kept,
            [NotKept { account: "b@example.com".into(), why: NotKeptWhy::StillRefused(-25293) }]
        );
        assert!(!io.dialog.get(), "no background read may find the dialog open");
    }

    /// Only the same bytes read back count as kept. Whatever else happened is
    /// said, and the readout holds what the keychain does, never an older copy.
    #[test]
    fn a_write_back_that_went_wrong_is_never_a_success() {
        let refused = || NotKeptWhy::WriteRefused("keychain write failed (-25308)".into());
        for (fault, why, now) in [
            (Fault::Refused, refused(), Some("a@example.com")),
            (Fault::Gone, NotKeptWhy::Gone, None),
            (Fault::RefusedAndGone, NotKeptWhy::Gone, None),
            (Fault::OtherBytes, NotKeptWhy::Changed, Some("other")),
        ] {
            let mut io = after_an_install(vec!["a@example.com"]);
            io.accounts = vec!["a@example.com"];
            io.fault = fault;
            let readout = scan_with(true, &io).unwrap();
            assert_eq!(readout.not_kept, [NotKept { account: "a@example.com".into(), why }]);
            let held: Vec<&[u8]> = readout.records.iter().map(|r| r.data.as_slice()).collect();
            assert_eq!(held, now.map(str::as_bytes).into_iter().collect::<Vec<_>>());
        }
    }

    /// An item with Tower's label under another name is read, never written.
    #[test]
    fn only_an_item_named_after_its_account_is_written_back() {
        let io = after_an_install(vec!["a@example.com"]);
        let row = ListedRow {
            service: "Some-other-item".into(),
            account: "a@example.com".into(),
            label: OWNERSHIP_MARKER.into(),
        };
        assert_eq!(keep(&row, b"a@example.com".to_vec(), &io).1, Err(NotKeptWhy::StillRefused(-25293)));
        assert!(io.pinned.borrow().is_empty());
    }

    #[test]
    fn service_naming_matches_swift() {
        assert_eq!(seat_service("work@example.com"), "Tower-seat-work@example.com");
        assert_eq!(OWNERSHIP_MARKER, "Tower-owned Claude seat v1");
    }
}
