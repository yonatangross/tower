//! Raw FFI to Security.framework for the seat write path.
//!
//! The `security-framework` crate deliberately omits the legacy `SecAccess`
//! API: Apple deprecated it without replacement, yet it remains the only
//! mechanism for per-item trusted-application ACLs on macOS generic passwords.
//! Every symbol here is loaded the way the Swift app uses it, documented in
//! SPIKE.md. All types are opaque CF pointers; the only layout-dependent
//! values are the CFString constants, which are exported data symbols.

#![allow(non_camel_case_types, dead_code, clippy::duplicated_attributes)]

use std::ffi::c_void;

pub type CFTypeRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDataRef = *const c_void;
pub type CFURLRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type SecAccessRef = *const c_void;
pub type SecTrustedApplicationRef = *const c_void;
pub type SecKeychainItemRef = *mut c_void;
pub type SecStaticCodeRef = *const c_void;
pub type OSStatus = i32;

pub const ERR_SEC_SUCCESS: OSStatus = 0;
pub const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
pub const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;
pub const ERR_SEC_INTERACTION_NOT_ALLOWED: OSStatus = -25308;
pub const ERR_SEC_AUTH_FAILED: OSStatus = -25293;
pub const ERR_SEC_USER_CANCELED: OSStatus = -128;

#[link(name = "Security", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    // Item operations.
    pub fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    pub fn SecItemUpdate(query: CFDictionaryRef, attributes: CFDictionaryRef) -> OSStatus;
    pub fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
    pub fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;

    // Legacy ACL objects.
    pub fn SecAccessCreate(descriptor: CFStringRef, trustedlist: CFArrayRef, access: *mut SecAccessRef) -> OSStatus;
    pub fn SecTrustedApplicationCreateFromPath(path: *const i8, app: *mut SecTrustedApplicationRef) -> OSStatus;
    pub fn SecTrustedApplicationCopyData(app: SecTrustedApplicationRef, data: *mut CFDataRef) -> OSStatus;
    pub fn SecKeychainItemSetAccess(item: SecKeychainItemRef, access: SecAccessRef) -> OSStatus;
    pub fn SecKeychainItemCopyAccess(item: SecKeychainItemRef, access: *mut SecAccessRef) -> OSStatus;
    pub fn SecKeychainItemGetTypeID() -> u64;
    pub fn SecAccessCopyACLList(access: SecAccessRef, aclList: *mut CFArrayRef) -> OSStatus;
    pub fn SecACLCopyContents(acl: CFTypeRef, applicationList: *mut CFArrayRef, description: *mut CFStringRef, promptSelector: *mut u32) -> OSStatus;
    pub fn SecACLCopyAuthorizations(acl: CFTypeRef) -> CFArrayRef;

    // Code signing validation.
    pub fn SecStaticCodeCreateWithPath(path: CFURLRef, flags: u32, staticCode: *mut SecStaticCodeRef) -> OSStatus;
    pub fn SecStaticCodeCheckValidity(staticCode: SecStaticCodeRef, flags: u32, requirement: CFTypeRef) -> OSStatus;

    // Process-wide interaction gate.
    pub fn SecKeychainGetStatus(keychain: CFTypeRef, status: *mut u32) -> OSStatus;
    pub fn SecKeychainSetUserInteractionAllowed(state: u8) -> OSStatus;

    // CoreFoundation helpers.
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFDateGetAbsoluteTime(date: CFTypeRef) -> f64;
    pub fn CFDateGetTypeID() -> u64;
    pub fn CFDictionaryGetValue(dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFGetTypeID(cf: CFTypeRef) -> u64;
    pub fn CFArrayGetCount(array: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(array: CFArrayRef, idx: isize) -> CFTypeRef;
    pub fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
    pub fn CFDataGetLength(data: CFDataRef) -> isize;
    pub fn CFStringCreateWithCString(alloc: CFTypeRef, cstr: *const i8, encoding: u32) -> CFStringRef;
    pub fn CFStringGetCStringPtr(string: CFStringRef, encoding: u32) -> *const i8;
    pub fn CFStringGetLength(string: CFStringRef) -> isize;
    pub fn CFStringGetCString(string: CFStringRef, buffer: *mut i8, buffer_size: isize, encoding: u32) -> u8;
    pub fn CFArrayCreate(alloc: CFTypeRef, values: *const CFTypeRef, num_values: isize, callbacks: CFTypeRef) -> CFArrayRef;
    pub fn CFURLCreateWithFileSystemPath(alloc: CFTypeRef, path: CFStringRef, style: isize, is_directory: u8) -> CFURLRef;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: isize,
        key_callbacks: CFTypeRef,
        value_callbacks: CFTypeRef,
    ) -> CFDictionaryRef;
    pub fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, length: isize) -> CFDataRef;
    pub fn CFNumberCreate(alloc: CFTypeRef, the_type: isize, value_ptr: *const c_void) -> CFTypeRef;
}

pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x08000100;

// Exported CFString constants for the SecItem query vocabulary. These are
// data symbols: the binding is a pointer to the constant, so the value must
// be read through the indirection.
#[link(name = "Security", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    #[link_name = "kSecClass"]
    static K_SEC_CLASS_SYM: CFStringRef;
    #[link_name = "kSecClassGenericPassword"]
    static K_SEC_CLASS_GENERIC_PASSWORD_SYM: CFStringRef;
    #[link_name = "kSecAttrService"]
    static K_SEC_ATTR_SERVICE_SYM: CFStringRef;
    #[link_name = "kSecAttrModificationDate"]
    static K_SEC_ATTR_MODIFICATION_DATE_SYM: CFStringRef;
    #[link_name = "kSecAttrAccount"]
    static K_SEC_ATTR_ACCOUNT_SYM: CFStringRef;
    #[link_name = "kSecAttrLabel"]
    static K_SEC_ATTR_LABEL_SYM: CFStringRef;
    #[link_name = "kSecAttrAccess"]
    static K_SEC_ATTR_ACCESS_SYM: CFStringRef;
    #[link_name = "kSecValueData"]
    static K_SEC_VALUE_DATA_SYM: CFStringRef;
    #[link_name = "kSecMatchLimit"]
    static K_SEC_MATCH_LIMIT_SYM: CFStringRef;
    #[link_name = "kSecMatchLimitAll"]
    static K_SEC_MATCH_LIMIT_ALL_SYM: CFStringRef;
    #[link_name = "kSecMatchLimitOne"]
    static K_SEC_MATCH_LIMIT_ONE_SYM: CFStringRef;
    #[link_name = "kSecReturnAttributes"]
    static K_SEC_RETURN_ATTRIBUTES_SYM: CFStringRef;
    #[link_name = "kSecReturnData"]
    static K_SEC_RETURN_DATA_SYM: CFStringRef;
    #[link_name = "kSecReturnRef"]
    static K_SEC_RETURN_REF_SYM: CFStringRef;
    #[link_name = "kSecAttrAccessible"]
    static K_SEC_ATTR_ACCESSIBLE_SYM: CFStringRef;
    #[link_name = "kSecUseAuthenticationUI"]
    static K_SEC_USE_AUTHENTICATION_UI_SYM: CFStringRef;
    #[link_name = "kSecUseAuthenticationUIAllow"]
    static K_SEC_USE_AUTHENTICATION_UI_ALLOW_SYM: CFStringRef;
    #[link_name = "kSecUseAuthenticationUIFail"]
    static K_SEC_USE_AUTHENTICATION_UI_FAIL_SYM: CFStringRef;
    #[link_name = "kCFBooleanTrue"]
    static K_CF_BOOLEAN_TRUE_CONST: CFBooleanRef;

    // The default callback structs: passing their ADDRESS makes collections
    // retain their keys and values. Null callbacks do not retain, which is a
    // use-after-free the moment a temporary CFString drops.
    #[link_name = "kCFTypeDictionaryKeyCallBacks"]
    static K_CF_TYPE_DICT_KEY_CALLBACKS: c_void;
    #[link_name = "kCFTypeDictionaryValueCallBacks"]
    static K_CF_TYPE_DICT_VALUE_CALLBACKS: c_void;
    #[link_name = "kCFTypeArrayCallBacks"]
    static K_CF_TYPE_ARRAY_CALLBACKS: c_void;
}

pub fn dict_key_callbacks() -> CFTypeRef {
    unsafe { &K_CF_TYPE_DICT_KEY_CALLBACKS as *const c_void as CFTypeRef }
}

pub fn dict_value_callbacks() -> CFTypeRef {
    unsafe { &K_CF_TYPE_DICT_VALUE_CALLBACKS as *const c_void as CFTypeRef }
}

pub fn array_callbacks() -> CFTypeRef {
    unsafe { &K_CF_TYPE_ARRAY_CALLBACKS as *const c_void as CFTypeRef }
}

macro_rules! cfconstant {
    ($name:ident, $sym:ident) => {
        pub fn $name() -> CFStringRef {
            // The exported symbol IS the CFString value for object constants
            // declared as `const CFStringRef` in the framework: the linker
            // binds the symbol's address, whose contents are the object.
            unsafe { $sym }
        }
    };
}

cfconstant!(k_sec_class, K_SEC_CLASS_SYM);
cfconstant!(k_sec_class_generic_password, K_SEC_CLASS_GENERIC_PASSWORD_SYM);
cfconstant!(k_sec_attr_service, K_SEC_ATTR_SERVICE_SYM);
cfconstant!(k_sec_attr_modification_date, K_SEC_ATTR_MODIFICATION_DATE_SYM);
cfconstant!(k_sec_attr_account, K_SEC_ATTR_ACCOUNT_SYM);
cfconstant!(k_sec_attr_label, K_SEC_ATTR_LABEL_SYM);
cfconstant!(k_sec_attr_access, K_SEC_ATTR_ACCESS_SYM);
cfconstant!(k_sec_value_data, K_SEC_VALUE_DATA_SYM);
cfconstant!(k_sec_match_limit, K_SEC_MATCH_LIMIT_SYM);
cfconstant!(k_sec_match_limit_all, K_SEC_MATCH_LIMIT_ALL_SYM);
cfconstant!(k_sec_match_limit_one, K_SEC_MATCH_LIMIT_ONE_SYM);
cfconstant!(k_sec_return_attributes, K_SEC_RETURN_ATTRIBUTES_SYM);
cfconstant!(k_sec_return_data, K_SEC_RETURN_DATA_SYM);
cfconstant!(k_sec_return_ref, K_SEC_RETURN_REF_SYM);
cfconstant!(k_sec_attr_accessible, K_SEC_ATTR_ACCESSIBLE_SYM);
cfconstant!(k_sec_use_authentication_ui, K_SEC_USE_AUTHENTICATION_UI_SYM);
cfconstant!(k_sec_use_authentication_ui_allow, K_SEC_USE_AUTHENTICATION_UI_ALLOW_SYM);
cfconstant!(k_sec_use_authentication_ui_fail, K_SEC_USE_AUTHENTICATION_UI_FAIL_SYM);

pub fn k_cf_boolean_true() -> CFTypeRef {
    unsafe { K_CF_BOOLEAN_TRUE_CONST }
}

// Preferences domain read/write. CFPreferencesCopyAppValue follows the Copy
// rule: the caller owns the result and must release it.
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFPreferencesCopyAppValue(key: CFStringRef, app_id: CFStringRef) -> CFTypeRef;
    pub fn CFPreferencesSetAppValue(key: CFStringRef, value: CFTypeRef, app_id: CFStringRef);
    pub fn CFPreferencesAppSynchronize(app_id: CFStringRef) -> u8;
    pub fn CFStringGetTypeID() -> u64;
    pub fn CFArrayGetTypeID() -> u64;
    pub fn CFBooleanGetTypeID() -> u64;
    pub fn CFNumberGetTypeID() -> u64;
    pub fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    pub fn CFNumberGetValue(num: CFTypeRef, the_type: isize, out: *mut c_void) -> u8;
}

/// kCFNumberDoubleType in the CFNumberType enum.
pub const K_CF_NUMBER_DOUBLE_TYPE: isize = 13;

/// Small RAII wrapper so every CF object this crate creates or copies is
/// released exactly once.
pub struct CFObject(pub CFTypeRef);

impl std::fmt::Debug for CFObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CFObject({:?})", self.0)
    }
}

impl Drop for CFObject {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

/// Build a CFString from a Rust str.
pub fn cf_string(s: &str) -> Option<CFObject> {
    std::ffi::CString::new(s).ok().and_then(|cs| unsafe {
        let r = CFStringCreateWithCString(std::ptr::null(), cs.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if r.is_null() {
            None
        } else {
            Some(CFObject(r as CFTypeRef))
        }
    })
}

/// Read a CFString back into a Rust String.
///
/// # Safety
/// `s` must be a valid, live CFStringRef (or null, which yields None).
pub unsafe fn string_from_cf(s: CFStringRef) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let len = CFStringGetLength(s);
    let cap = (len as usize) * 4 + 1;
    let mut buf = vec![0i8; cap];
    if CFStringGetCString(s, buf.as_mut_ptr(), cap as isize, K_CF_STRING_ENCODING_UTF8) == 0 {
        return None;
    }
    let cstr = std::ffi::CStr::from_ptr(buf.as_ptr());
    Some(cstr.to_string_lossy().into_owned())
}

/// Build a CFDictionary from parallel key/value slices. Keys and values must
/// already be CF objects; the dictionary retains them and the caller keeps
/// ownership of its own references.
pub fn cf_dictionary(pairs: &[(CFTypeRef, CFTypeRef)]) -> CFObject {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    unsafe {
        let d = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as isize,
            dict_key_callbacks(),
            dict_value_callbacks(),
        );
        CFObject(d as CFTypeRef)
    }
}

/// Build a CFData wrapping a copy of the bytes.
pub fn cf_data(bytes: &[u8]) -> CFObject {
    unsafe {
        let d = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
        CFObject(d as CFTypeRef)
    }
}
