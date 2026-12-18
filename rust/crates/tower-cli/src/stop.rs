//! A stop signal ends this process between seat renewals.
//!
//! launchd, a logout and the MCP client stop a process with SIGTERM, a terminal
//! with SIGINT or SIGHUP, and the default is to die on the spot: a token the
//! provider has just replaced would be gone before it is saved.

use std::sync::atomic::{AtomicBool, Ordering};

const STOPS: [i32; 3] = [1, 2, 15]; // SIGHUP, SIGINT, SIGTERM
static ASKED: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

/// Only sets a flag: nothing else is safe inside a signal handler.
extern "C" fn on_stop(_signum: i32) {
    ASKED.store(true, Ordering::SeqCst);
}

/// From here on a stop means "end when no renewal is under way", with this exit
/// code: 0 where stopping is how it normally ends, else the work is unfinished.
pub fn when_idle(code: i32) {
    for signum in STOPS {
        unsafe { signal(signum, on_stop) };
    }
    std::thread::spawn(move || loop {
        if ASKED.load(Ordering::SeqCst) {
            tower_refresh::exit_when_idle(code);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    });
}
