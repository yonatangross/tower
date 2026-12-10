//! Tower's preference domain through CFPreferences.
//!
//! The domain is fixed at the installed product id for every entry point: a
//! bare binary, the symlinked CLI and the MCP server all read the settings the
//! panel writes. The Swift comment that motivated this (`UserDefaults.standard`
//! falls back to the domain `tower` for a symlinked CLI, which silently split
//! the settings) applies to any launcher, so the Rust port never derives the
//! domain from the process at all.

use crate::ffi::*;
use std::ffi::c_void;

/// The installed product's preference domain. The Rust bundle carries
/// `ai.yonyon.tower.rs` only so login items and privacy grants can coexist with
/// the Swift app during the rewrite. That suffix is not a settings partition:
/// Tower-rs is the replacement app, so it reads and writes the product domain.
pub const DOMAIN: &str = "ai.yonyon.tower";

/// The accidental domain older Swift CLI writes landed in when a symlinked
/// bare executable made `UserDefaults.standard` fall back to the process name.
/// Real operator entries still live there, so the installed product domain
/// falls back to it while new writes go only to the resolved domain. Removes
/// clear both in that case, so a cleared entry cannot resurrect from the
/// fallback. Dev-copy domains do not fall back: their isolation is the point.
pub const LEGACY_CLI_DOMAIN: &str = "tower";

/// Demo mode gets its own empty suite and never falls back to operator state.
pub const DEMO_DOMAIN: &str = "ai.yonyon.tower.demo";

/// The coexistence bundle id build-app-rs.sh stamps. Unlike an ordinary dev
/// suffix this one is not a data partition: it exists only so macOS can tell
/// the Swift and replacement Rust apps apart for login items and privacy
/// grants while both are installed.
pub const RS_BUNDLE_IDENTIFIER: &str = "ai.yonyon.tower.rs";

fn bundle_identifier_from_info_plist(text: &str) -> Option<String> {
    let key = "<key>CFBundleIdentifier</key>";
    let after_key = text.split_once(key)?.1;
    let after_open = after_key.split_once("<string>")?.1;
    let (id, _) = after_open.split_once("</string>")?;
    let id = id.trim();
    if id.is_empty() { None } else { Some(id.to_string()) }
}

/// The bundle id of the enclosing .app after resolving symlinks, the same
/// shape ProductIdentity.runningBundle establishes in the Swift app. A bare
/// cargo-built binary is not in a bundle and therefore has no id.
fn running_bundle_identifier() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let real = exe.canonicalize().unwrap_or(exe);
    let macos = real.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app.extension()?.to_str()? != "app" {
        return None;
    }
    let text = std::fs::read_to_string(contents.join("Info.plist")).ok()?;
    bundle_identifier_from_info_plist(&text)
}

/// TowerPreferences.domainName ported, with the one deliberate rewrite carve
/// out: any non-empty bundle id is the domain, because product-id suffixes are
/// how Swift dev copies isolate their settings. The `.rs` coexistence id is
/// the exception above and shares the installed product domain. A bare binary
/// also reads the installed product domain, exactly as the Swift rule states.
pub fn domain_for_bundle(running_bundle_identifier: Option<&str>, demo: bool) -> String {
    if demo {
        return DEMO_DOMAIN.to_string();
    }
    match running_bundle_identifier {
        Some(id) if !id.is_empty() && id != RS_BUNDLE_IDENTIFIER => id.to_string(),
        _ => DOMAIN.to_string(),
    }
}

/// The domain new writes use. Kept as a function so the demo rule is visible
/// at every call site instead of becoming a second source of truth.
pub fn settings_domain() -> String {
    let demo = std::env::var("TOWER_DEMO").as_deref() == Ok("1");
    domain_for_bundle(running_bundle_identifier().as_deref(), demo)
}

fn read_domains() -> Vec<String> {
    let primary = settings_domain();
    if primary == DOMAIN {
        vec![primary, LEGACY_CLI_DOMAIN.to_string()]
    } else {
        vec![primary]
    }
}

fn copy_value_in(domain: &str, key: &str) -> Option<CFObject> {
    unsafe {
        let k = cf_string(key)?;
        let d = cf_string(domain)?;
        let raw = CFPreferencesCopyAppValue(k.0 as CFStringRef, d.0 as CFStringRef);
        if raw.is_null() {
            None
        } else {
            Some(CFObject(raw))
        }
    }
}

fn read_string_in(domain: &str, key: &str) -> Option<String> {
    let obj = copy_value_in(domain, key)?;
    unsafe {
        if CFGetTypeID(obj.0) != CFStringGetTypeID() {
            return None;
        }
        string_from_cf(obj.0 as CFStringRef)
    }
}

fn read_double_in(domain: &str, key: &str) -> Option<f64> {
    let obj = copy_value_in(domain, key)?;
    unsafe {
        if CFGetTypeID(obj.0) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: f64 = 0.0;
        if CFNumberGetValue(obj.0, K_CF_NUMBER_DOUBLE_TYPE, &mut out as *mut f64 as *mut c_void) == 0
        {
            return None;
        }
        Some(out)
    }
}

fn read_bool_in(domain: &str, key: &str) -> Option<bool> {
    let obj = copy_value_in(domain, key)?;
    unsafe {
        if CFGetTypeID(obj.0) == CFBooleanGetTypeID() {
            return Some(CFBooleanGetValue(obj.0) != 0);
        }
        if CFGetTypeID(obj.0) == CFNumberGetTypeID() {
            let mut out: f64 = 0.0;
            if CFNumberGetValue(obj.0, K_CF_NUMBER_DOUBLE_TYPE, &mut out as *mut f64 as *mut c_void) != 0 {
                return Some(out != 0.0);
            }
        }
        None
    }
}

fn read_string_array_in(domain: &str, key: &str) -> Option<Vec<String>> {
    let obj = copy_value_in(domain, key)?;
    unsafe {
        if CFGetTypeID(obj.0) != CFArrayGetTypeID() {
            return None;
        }
        let count = CFArrayGetCount(obj.0);
        let mut out = Vec::new();
        for i in 0..count {
            let item = CFArrayGetValueAtIndex(obj.0, i);
            if CFGetTypeID(item) == CFStringGetTypeID() {
                if let Some(s) = string_from_cf(item as CFStringRef) {
                    out.push(s);
                }
            }
        }
        Some(out)
    }
}

fn read_string_domains<S: AsRef<str>>(key: &str, domains: &[S]) -> Option<String> {
    domains.iter().find_map(|domain| read_string_in(domain.as_ref(), key))
}

fn read_string_array_domains<S: AsRef<str>>(key: &str, domains: &[S]) -> Option<Vec<String>> {
    domains
        .iter()
        .find_map(|domain| read_string_array_in(domain.as_ref(), key))
}

fn read_double_domains<S: AsRef<str>>(key: &str, domains: &[S]) -> Option<f64> {
    domains.iter().find_map(|domain| read_double_in(domain.as_ref(), key))
}

fn read_bool_domains<S: AsRef<str>>(key: &str, domains: &[S]) -> Option<bool> {
    domains.iter().find_map(|domain| read_bool_in(domain.as_ref(), key))
}

pub fn read_string(key: &str) -> Option<String> {
    read_string_domains(key, &read_domains())
}

pub fn read_string_array(key: &str) -> Option<Vec<String>> {
    read_string_array_domains(key, &read_domains())
}

pub fn read_double(key: &str) -> Option<f64> {
    read_double_domains(key, &read_domains())
}

pub fn read_bool(key: &str) -> Option<bool> {
    read_bool_domains(key, &read_domains())
}

fn write_string_in(domain: &str, key: &str, value: &str) -> bool {
    unsafe {
        let Some(k) = cf_string(key) else { return false };
        let Some(v) = cf_string(value) else { return false };
        let Some(d) = cf_string(domain) else { return false };
        CFPreferencesSetAppValue(k.0 as CFStringRef, v.0, d.0 as CFStringRef);
        CFPreferencesAppSynchronize(d.0 as CFStringRef) != 0
    }
}

fn write_double_in(domain: &str, key: &str, value: f64) -> bool {
    unsafe {
        let Some(k) = cf_string(key) else { return false };
        let Some(d) = cf_string(domain) else { return false };
        let v = CFNumberCreate(std::ptr::null(), K_CF_NUMBER_DOUBLE_TYPE, &value as *const f64 as *const c_void);
        if v.is_null() {
            return false;
        }
        let num = CFObject(v);
        CFPreferencesSetAppValue(k.0 as CFStringRef, num.0, d.0 as CFStringRef);
        CFPreferencesAppSynchronize(d.0 as CFStringRef) != 0
    }
}

fn remove_in(domain: &str, key: &str) -> bool {
    unsafe {
        let Some(k) = cf_string(key) else { return false };
        let Some(d) = cf_string(domain) else { return false };
        CFPreferencesSetAppValue(k.0 as CFStringRef, std::ptr::null(), d.0 as CFStringRef);
        CFPreferencesAppSynchronize(d.0 as CFStringRef) != 0
    }
}

/// Write one string preference and synchronize. Returns false when the key or
/// domain could not be constructed; CFPreferences itself reports no error.
pub fn write_string(key: &str, value: &str) -> bool {
    write_string_in(&settings_domain(), key, value)
}

/// Write one double preference and synchronize.
pub fn write_double(key: &str, value: f64) -> bool {
    write_double_in(&settings_domain(), key, value)
}

/// Remove one preference and synchronize. When the product domain is active
/// the legacy CLI fallback is cleared too, because otherwise a removed key
/// would reappear on the next read. Dev-copy domains stay isolated from it.
pub fn remove(key: &str) -> bool {
    let domain = settings_domain();
    let primary = remove_in(&domain, key);
    if domain == DOMAIN {
        remove_in(LEGACY_CLI_DOMAIN, key) && primary
    } else {
        primary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_resolution_matches_swift_with_rs_replacement_exception() {
        assert_eq!(domain_for_bundle(None, false), DOMAIN);
        assert_eq!(domain_for_bundle(Some(""), false), DOMAIN);
        assert_eq!(domain_for_bundle(Some(DOMAIN), false), DOMAIN);
        assert_eq!(domain_for_bundle(Some(RS_BUNDLE_IDENTIFIER), false), DOMAIN);
        assert_eq!(
            domain_for_bundle(Some("ai.yonyon.tower.dev"), false),
            "ai.yonyon.tower.dev"
        );
        assert_eq!(
            domain_for_bundle(Some("ai.yonyon.tower.dev"), true),
            DEMO_DOMAIN
        );
    }

    #[test]
    fn info_plist_identifier_extracts_the_bundle_id() {
        let text = r#"<?xml version="1.0"?><plist><dict>
            <key>CFBundleIdentifier</key><string>ai.yonyon.tower.rs</string>
        </dict></plist>"#;
        assert_eq!(
            bundle_identifier_from_info_plist(text).as_deref(),
            Some(RS_BUNDLE_IDENTIFIER)
        );
        assert_eq!(bundle_identifier_from_info_plist("<plist/>"), None);
    }

    #[test]
    fn missing_key_reads_none() {
        assert_eq!(read_string("tower.test.no-such-key-ever"), None);
        assert_eq!(read_string_array("tower.test.no-such-key-ever"), None);
        assert_eq!(read_double("tower.test.no-such-key-ever"), None);
    }

    /// A write/read/remove round trip against the real domain. Safe in tests:
    /// the key is namespaced to the test and removed at the end even on failure.
    #[test]
    fn write_read_remove_round_trip() {
        let key = "tower.test.roundtrip";
        remove(key);
        assert!(write_string(key, "hello"));
        assert_eq!(read_string(key).as_deref(), Some("hello"));
        assert!(write_double(key, 42.5));
        // The string read now misses because the number replaced it.
        assert_eq!(read_double(key), Some(42.5));
        assert!(remove(key));
        assert_eq!(read_string(key), None);
    }

    #[test]
    fn product_domain_wins_and_legacy_fills_only_gaps() {
        let key = "tower.test.domain-fallback";
        let domains = [DOMAIN, LEGACY_CLI_DOMAIN];
        remove_in(DOMAIN, key);
        remove_in(LEGACY_CLI_DOMAIN, key);

        assert!(write_double_in(LEGACY_CLI_DOMAIN, key, 7.95));
        assert_eq!(read_double_domains(key, &domains), Some(7.95));

        assert!(write_double_in(DOMAIN, key, 8.25));
        assert_eq!(read_double_domains(key, &domains), Some(8.25));
        assert!(remove_in(DOMAIN, key));
        assert_eq!(read_double_domains(key, &domains), Some(7.95));
        assert!(remove_in(LEGACY_CLI_DOMAIN, key));
        assert_eq!(read_double_domains(key, &domains), None);
    }

    #[test]
    fn remove_clears_the_legacy_fallback_too() {
        let key = "tower.test.remove-fallback";
        remove_in(DOMAIN, key);
        remove_in(LEGACY_CLI_DOMAIN, key);
        assert!(write_string_in(LEGACY_CLI_DOMAIN, key, "legacy"));
        assert!(write_string_in(DOMAIN, key, "canonical"));
        assert!(remove(key));
        assert_eq!(read_string_in(DOMAIN, key), None);
        assert_eq!(read_string_in(LEGACY_CLI_DOMAIN, key), None);
    }
}
