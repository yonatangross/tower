//! When the panel closes and when it may open again. Pure state, no AppKit,
//! so the rules are tested without a screen.
//!
//! The trap this shape avoids: hiding the panel makes it lose key, and AppKit
//! reports that as a second close from inside the first. `Gate` marks itself
//! hidden before the caller orders the window out, so the echo is refused.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A click on the menu bar item that lands this soon after the panel closed on
/// focus loss is the same click, and must not reopen what it just closed.
pub const REOPEN_WINDOW: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dismissal {
    Escape,
    LostFocus,
    OutsideClick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Show,
    Hide,
    Nothing,
}

/// What surrounds a close request.
#[derive(Debug, Clone, Copy, Default)]
pub struct Around {
    /// A dialog Tower itself opened is up.
    pub own_dialog: bool,
    /// A mouse button is down on Tower's own menu bar item: that item's action
    /// will toggle the panel, so nothing else may close it first.
    pub pressing_status_item: bool,
}

#[derive(Debug, Default)]
pub struct Gate {
    visible: bool,
    lost_focus_at: Option<Instant>,
}

impl Gate {
    pub const fn new() -> Self {
        Gate { visible: false, lost_focus_at: None }
    }

    pub fn shown(&mut self) {
        self.visible = true;
    }

    /// True when the caller must now order the panel out.
    pub fn dismiss(&mut self, why: Dismissal, around: Around, now: Instant) -> bool {
        // Esc is a key press aimed at the panel, so nothing around it matters.
        let kept = why != Dismissal::Escape && (around.own_dialog || around.pressing_status_item);
        if !self.visible || kept {
            return false;
        }
        self.visible = false;
        self.lost_focus_at = (why == Dismissal::LostFocus).then_some(now);
        true
    }

    /// The menu bar item was clicked.
    pub fn status_click(&mut self, now: Instant) -> Act {
        if self.visible {
            return self.hide();
        }
        match self.lost_focus_at {
            Some(at) if now.duration_since(at) < REOPEN_WINDOW => Act::Nothing,
            _ => Act::Show,
        }
    }

    /// The global hotkey. No reopen window: a key press is never the echo of a click.
    pub fn hotkey(&mut self) -> Act {
        if self.visible {
            self.hide()
        } else {
            Act::Show
        }
    }

    fn hide(&mut self) -> Act {
        self.visible = false;
        self.lost_focus_at = None;
        Act::Hide
    }
}

static OWN_DIALOGS: AtomicUsize = AtomicUsize::new(0);

/// Held while Tower has a system dialog up (the Keychain one, on Re-trust).
/// Any thread may hold it; dropping it releases it.
pub struct DialogHold(());

impl DialogHold {
    pub fn new() -> Self {
        OWN_DIALOGS.fetch_add(1, Ordering::SeqCst);
        DialogHold(())
    }

    pub fn any() -> bool {
        OWN_DIALOGS.load(Ordering::SeqCst) > 0
    }
}

impl Default for DialogHold {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DialogHold {
    fn drop(&mut self) {
        OWN_DIALOGS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAR: Around = Around { own_dialog: false, pressing_status_item: false };

    fn open() -> Gate {
        let mut gate = Gate::new();
        gate.shown();
        gate
    }

    #[test]
    fn each_reason_closes_an_open_panel_once() {
        for why in [Dismissal::Escape, Dismissal::LostFocus, Dismissal::OutsideClick] {
            let mut gate = open();
            let now = Instant::now();
            assert!(gate.dismiss(why, CLEAR, now), "{why:?}");
            // Hiding the window reports lost focus again, from inside the close.
            assert!(!gate.dismiss(Dismissal::LostFocus, CLEAR, now), "{why:?}");
        }
    }

    #[test]
    fn a_hidden_panel_has_nothing_to_close() {
        assert!(!Gate::new().dismiss(Dismissal::OutsideClick, CLEAR, Instant::now()));
    }

    #[test]
    fn the_click_that_took_focus_does_not_reopen() {
        let mut gate = open();
        let t = Instant::now();
        gate.dismiss(Dismissal::LostFocus, CLEAR, t);
        assert_eq!(gate.status_click(t + Duration::from_millis(100)), Act::Nothing);
        assert_eq!(gate.status_click(t + Duration::from_millis(500)), Act::Show);
    }

    #[test]
    fn escape_and_outside_click_do_not_delay_the_next_click() {
        for why in [Dismissal::Escape, Dismissal::OutsideClick] {
            let mut gate = open();
            let t = Instant::now();
            gate.dismiss(why, CLEAR, t);
            assert_eq!(gate.status_click(t), Act::Show, "{why:?}");
        }
    }

    #[test]
    fn a_click_on_the_item_while_open_closes_and_does_not_reopen() {
        let mut gate = open();
        let t = Instant::now();
        let pressing = Around { pressing_status_item: true, ..CLEAR };
        // Mouse down: neither the focus loss nor the monitor may act.
        assert!(!gate.dismiss(Dismissal::LostFocus, pressing, t));
        assert!(!gate.dismiss(Dismissal::OutsideClick, pressing, t));
        // Mouse up, however long it was held: the item's action closes.
        assert_eq!(gate.status_click(t + Duration::from_secs(2)), Act::Hide);
    }

    #[test]
    fn towers_own_dialog_keeps_the_panel_but_escape_still_closes() {
        let dialog = Around { own_dialog: true, ..CLEAR };
        let mut gate = open();
        let now = Instant::now();
        assert!(!gate.dismiss(Dismissal::LostFocus, dialog, now));
        assert!(!gate.dismiss(Dismissal::OutsideClick, dialog, now));
        assert!(gate.dismiss(Dismissal::Escape, dialog, now));
    }

    #[test]
    fn the_hotkey_toggles_even_right_after_a_focus_loss() {
        let mut gate = open();
        assert_eq!(gate.hotkey(), Act::Hide);
        gate.shown();
        gate.dismiss(Dismissal::LostFocus, CLEAR, Instant::now());
        assert_eq!(gate.hotkey(), Act::Show);
    }

    #[test]
    fn a_dialog_hold_lasts_as_long_as_it_is_held() {
        let hold = DialogHold::new();
        assert!(DialogHold::any());
        drop(hold);
        assert!(!DialogHold::any());
    }
}
