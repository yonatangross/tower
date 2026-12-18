//! A stop signal ends the app and the MCP server between seat renewals.
//!
//! launchd, a logout and the MCP client all stop a process with SIGTERM, and its
//! default is to die on the spot: a token the provider has just replaced would
//! be gone before it is saved.

use std::sync::atomic::{AtomicBool, Ordering};

const SIGTERM: i32 = 15;
static ASKED: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

/// Only sets a flag: nothing else is safe inside a signal handler.
extern "C" fn on_term(_signum: i32) {
    ASKED.store(true, Ordering::SeqCst);
}

/// From here on SIGTERM means "stop when no renewal is under way".
pub fn when_idle(store: tower_store::Store) {
    unsafe { signal(SIGTERM, on_term) };
    std::thread::spawn(move || loop {
        if ASKED.load(Ordering::SeqCst) {
            tower_refresh::exit_when_idle(&store);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    });
}
