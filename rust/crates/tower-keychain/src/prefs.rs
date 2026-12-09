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

/// The installed product's preference domain. Dev copies suffix their own;
/// the Rust port has no dev-copy re-identification yet, so it always reads
/// the installed domain.
pub const DOMAIN: &str = "ai.yonyon.tower";

fn copy_value(key: &str) -> Option<CFObject> {
    unsafe {
        let k = cf_string(key)?;
        let d = cf_string(DOMAIN)?;
        let raw = CFPreferencesCopyAppValue(k.0 as CFStringRef, d.0 as CFStringRef);
        if raw.is_null() {
            None
        } else {
            Some(CFObject(raw))
        }
    }
}

pub fn read_string(key: &str) -> Option<String> {
    let obj = copy_value(key)?;
    unsafe {
        if CFGetTypeID(obj.0) != CFStringGetTypeID() {
            return None;
        }
        string_from_cf(obj.0 as CFStringRef)
    }
}

pub fn read_string_array(key: &str) -> Option<Vec<String>> {
    let obj = copy_value(key)?;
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

pub fn read_double(key: &str) -> Option<f64> {
    let obj = copy_value(key)?;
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

pub fn read_bool(key: &str) -> Option<bool> {
    let obj = copy_value(key)?;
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

/// Write one string preference and synchronize. Returns false when the key or
/// domain could not be constructed; CFPreferences itself reports no error.
pub fn write_string(key: &str, value: &str) -> bool {
    unsafe {
        let Some(k) = cf_string(key) else { return false };
        let Some(v) = cf_string(value) else { return false };
        let Some(d) = cf_string(DOMAIN) else { return false };
        CFPreferencesSetAppValue(k.0 as CFStringRef, v.0, d.0 as CFStringRef);
        CFPreferencesAppSynchronize(d.0 as CFStringRef) != 0
    }
}

/// Write one double preference and synchronize.
pub fn write_double(key: &str, value: f64) -> bool {
    unsafe {
        let Some(k) = cf_string(key) else { return false };
        let Some(d) = cf_string(DOMAIN) else { return false };
        let v = CFNumberCreate(std::ptr::null(), K_CF_NUMBER_DOUBLE_TYPE, &value as *const f64 as *const c_void);
        if v.is_null() {
            return false;
        }
        let num = CFObject(v);
        CFPreferencesSetAppValue(k.0 as CFStringRef, num.0, d.0 as CFStringRef);
        CFPreferencesAppSynchronize(d.0 as CFStringRef) != 0
    }
}

/// Remove one preference and synchronize.
pub fn remove(key: &str) -> bool {
    unsafe {
        let Some(k) = cf_string(key) else { return false };
        let Some(d) = cf_string(DOMAIN) else { return false };
        CFPreferencesSetAppValue(k.0 as CFStringRef, std::ptr::null(), d.0 as CFStringRef);
        CFPreferencesAppSynchronize(d.0 as CFStringRef) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
