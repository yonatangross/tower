//! The real panel class, driven through AppKit's own entry points: proves the
//! overrides are wired, which `dismiss::Gate`'s unit tests cannot.
//!
//! No harness, because AppKit needs the main thread. The panel is transparent,
//! off screen and never made key, so it takes no focus from whoever is working.

use std::cell::RefCell;
use std::time::Instant;

use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;
use tower_ui::dismiss::{Around, Dismissal, Gate};
use tower_ui::panel::StatusPanel;

thread_local! {
    static SEEN: RefCell<Vec<Dismissal>> = const { RefCell::new(Vec::new()) };
}

fn record(why: Dismissal) {
    SEEN.with(|s| s.borrow_mut().push(why));
}

fn taken() -> Vec<Dismissal> {
    SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

fn key(panel: &StatusPanel, code: u16, chars: &str) {
    let chars = NSString::from_str(chars);
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        CGPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        panel.windowNumber(),
        None,
        &chars,
        &chars,
        false,
        code,
    )
    .expect("AppKit builds a key event");
    panel.sendEvent(&event);
}

fn main() {
    let mtm = MainThreadMarker::new().expect("this test has no harness, so it is on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let panel = StatusPanel::new(
        mtm,
        CGRect::new(CGPoint::new(-20_000.0, -20_000.0), CGSize::new(200.0, 120.0)),
        record,
    );
    panel.setAlphaValue(0.0);

    assert!(!panel.hidesOnDeactivate(), "AppKit would hide it behind the gate's back");
    assert!(panel.canBecomeKeyWindow(), "Esc needs a key panel");

    key(&panel, 0, "a");
    key(&panel, 36, "\r");
    assert_eq!(taken(), [], "other keys keep the panel open");

    key(&panel, 53, "\u{1b}");
    assert_eq!(taken(), [Dismissal::Escape]);

    let _: () = unsafe { msg_send![&*panel, resignKeyWindow] };
    assert_eq!(taken(), [Dismissal::LostFocus], "a click elsewhere arrives as this");

    // The echo: ordering the panel out reports lost focus again.
    let mut gate = Gate::new();
    panel.orderFrontRegardless();
    gate.shown();
    key(&panel, 53, "\u{1b}");
    let mut closes = 0;
    for why in taken() {
        if gate.dismiss(why, Around::default(), Instant::now()) {
            closes += 1;
            panel.orderOut(None);
            let _: () = unsafe { msg_send![&*panel, resignKeyWindow] };
        }
    }
    for why in taken() {
        closes += usize::from(gate.dismiss(why, Around::default(), Instant::now()));
    }
    assert_eq!(closes, 1);
    assert!(!panel.isVisible());

    println!("panel_dismiss: all passed");
}
