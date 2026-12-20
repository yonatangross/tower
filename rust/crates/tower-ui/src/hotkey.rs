//! The global hotkey. Carbon RegisterEventHotKey, as the Swift app does it: it
//! needs no Accessibility or Input Monitoring permission and consumes the key.
//!
//! cmd+period is also macOS's "cancel" key; while Tower runs, Tower gets it.
//! That was chosen for the Swift app and is kept.

use std::ffi::c_void;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub key_code: u32,
    pub modifiers: u32,
    pub name: &'static str,
}

const PERIOD: u32 = 47;
const CMD: u32 = 1 << 8;
const OPTION: u32 = 1 << 11;
const CONTROL: u32 = 1 << 12;

pub const PANEL: Chord = Chord { key_code: PERIOD, modifiers: CMD, name: "cmd+period" };
/// A demo panel may run beside the real app, so it never takes the real chord.
pub const DEMO: Chord = Chord { key_code: PERIOD, modifiers: CONTROL | OPTION | CMD, name: "ctrl+option+cmd+period" };

pub fn chord(demo: bool) -> Chord {
    if demo {
        DEMO
    } else {
        PANEL
    }
}

#[repr(C)]
struct EventTypeSpec {
    class: u32,
    kind: u32,
}

#[repr(C)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

type Handler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: Handler,
        count: usize,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: *mut c_void,
        options: u32,
        out: *mut *mut c_void,
    ) -> i32;
}

static PRESSED: OnceLock<fn()> = OnceLock::new();

// Tower registers one hotkey, so the event needs no decoding.
extern "C" fn on_hotkey(_next: *mut c_void, _event: *mut c_void, _data: *mut c_void) -> i32 {
    if let Some(pressed) = PRESSED.get() {
        pressed();
    }
    0
}

/// Register the chord for the life of the process. Call once, on the main
/// thread. Another app holding the same chord does not make this fail: Carbon
/// allows that, so success means "registered", not "ours alone".
pub fn register(chord: Chord, pressed: fn()) -> Result<(), String> {
    PRESSED.set(pressed).map_err(|_| "the hotkey is already set up".to_string())?;
    // 'keyb', kEventHotKeyPressed.
    let kind = EventTypeSpec { class: u32::from_be_bytes(*b"keyb"), kind: 5 };
    let mut handler_ref = std::ptr::null_mut();
    let mut hotkey_ref = std::ptr::null_mut();
    // SAFETY: the pointers are locals that outlive the calls, the handler is a
    // plain function, and neither returned reference is ever released.
    unsafe {
        let target = GetApplicationEventTarget();
        let status = InstallEventHandler(target, on_hotkey, 1, &kind, std::ptr::null_mut(), &mut handler_ref);
        status_words(chord, "event handler", status)?;
        let id = EventHotKeyId { signature: u32::from_be_bytes(*b"TWRS"), id: 1 };
        let status = RegisterEventHotKey(chord.key_code, chord.modifiers, id, target, 0, &mut hotkey_ref);
        status_words(chord, "hotkey", status)
    }
}

/// Carbon answers with a number only; say what failed and for which keys.
fn status_words(chord: Chord, what: &str, status: i32) -> Result<(), String> {
    match status {
        0 => Ok(()),
        _ => Err(format!("{} does not open the panel: the {what} was not registered (Carbon status {status})", chord.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_registration_says_which_keys_and_the_status() {
        assert_eq!(status_words(PANEL, "hotkey", 0), Ok(()));
        let why = status_words(PANEL, "hotkey", -9878).unwrap_err();
        assert!(why.contains("cmd+period") && why.contains("-9878"), "{why}");
    }

    #[test]
    fn the_demo_panel_never_takes_the_real_chord() {
        assert_eq!(chord(false), PANEL);
        assert_ne!(chord(true).modifiers, PANEL.modifiers);
    }
}
