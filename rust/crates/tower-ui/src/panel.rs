//! The panel window. It only reports close requests; `dismiss::Gate` decides.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBackingStoreType, NSEvent, NSEventType, NSPanel, NSWindowStyleMask};
use objc2_core_foundation::CGRect;
use objc2_foundation::NSObject;

use crate::dismiss::Dismissal;

const ESCAPE_KEY_CODE: u16 = 53;

pub struct Ivars {
    on_dismiss: Cell<fn(Dismissal)>,
}

define_class!(
    #[unsafe(super(NSPanel, objc2_app_kit::NSWindow, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TowerStatusPanel"]
    #[ivars = Ivars]
    pub struct StatusPanel;

    impl StatusPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        /// Esc is taken here, before the web view: a first responder that uses
        /// the key would end the responder chain and the panel would stay open.
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            if event.r#type() == NSEventType::KeyDown && event.keyCode() == ESCAPE_KEY_CODE {
                (self.ivars().on_dismiss.get())(Dismissal::Escape);
                return;
            }
            let _: () = unsafe { msg_send![super(self), sendEvent: event] };
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&NSObject>) {
            (self.ivars().on_dismiss.get())(Dismissal::Escape);
        }

        /// A click in another app or on the desktop takes key from the panel.
        #[unsafe(method(resignKeyWindow))]
        fn resign_key(&self) {
            let _: () = unsafe { msg_send![super(self), resignKeyWindow] };
            (self.ivars().on_dismiss.get())(Dismissal::LostFocus);
        }
    }
);

impl StatusPanel {
    pub fn new(mtm: MainThreadMarker, rect: CGRect, on_dismiss: fn(Dismissal)) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(Ivars { on_dismiss: Cell::new(on_dismiss) });
        let style = NSWindowStyleMask::NonactivatingPanel
            | NSWindowStyleMask::Titled
            | NSWindowStyleMask::FullSizeContentView;
        let panel: Retained<Self> = unsafe {
            msg_send![super(this), initWithContentRect: rect, styleMask: style,
                backing: NSBackingStoreType::Buffered, defer: false]
        };
        panel.setFloatingPanel(true);
        // AppKit's default hides a panel when its app deactivates, behind the
        // gate's back. Closing is the gate's job.
        panel.setHidesOnDeactivate(false);
        unsafe { panel.setReleasedWhenClosed(false) };
        panel
    }
}
