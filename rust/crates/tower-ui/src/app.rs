//! The AppKit shell hosts a preloaded weekly panel. The only state handoff
//! between the UI and the refresh machinery is the atomic store file, so
//! no background thread ever touches AppKit and nothing needs marshaling
//! onto the main thread.

use std::cell::RefCell;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{define_class, AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSEvent, NSEventMask, NSStatusBar,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSRunLoop, NSString, NSTimer};
use tower_core::AccountSnapshot;
use tower_store::Store;

use crate::dismiss::{Act, Around, DialogHold, Dismissal, Gate};
use crate::feed::{Retry, RowAction};
use crate::panel::StatusPanel;
use crate::render;

/// Five minutes, the interval `tower_freshness` reports. Each cycle asks the
/// usage endpoint once per remembered seat, and that endpoint answers 429 when
/// asked more often; 15 minute freshness needs no more than this.
const POLL_INTERVAL: Duration = Duration::from_secs(300);

pub(crate) const PANEL_WIDTH: CGFloat = 452.0;
pub(crate) const PANEL_HEIGHT: CGFloat = 680.0;
const MIN_PANEL_HEIGHT: CGFloat = 120.0;
const SCREEN_PANEL_MARGIN: CGFloat = 18.0;

struct UiState {
    panel: Retained<StatusPanel>,
    status_item: Retained<objc2_app_kit::NSStatusItem>,
    web: crate::webpanel::WebPanel,
    store: Store,
    last_feed_json: String,
    revision: u64,
    actions: Vec<Option<RowAction>>,
    refresh: mpsc::SyncSender<()>,
}

thread_local! {
    static STATE: RefCell<Option<UiState>> = const { RefCell::new(None) };
    // Apart from STATE on purpose: ordering the panel out calls back into
    // `dismiss` while the close is still running, so no borrow may span it.
    static GATE: RefCell<Gate> = const { RefCell::new(Gate::new()) };
}

fn with_state<R>(f: impl FnOnce(&mut UiState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut borrow = s.borrow_mut();
        borrow.as_mut().map(f)
    })
}

/// Quit, but not in the middle of a seat renewal. Off the main thread: the
/// wait is as long as the one renewal that is under way.
pub fn quit_when_idle() {
    std::thread::spawn(|| tower_refresh::exit_when_idle(0));
}

/// User-initiated Keychain re-trust, followed by one immediate refresh when
/// the read is permitted. The store clone is taken on the main thread because
/// UiState is thread-local; Keychain and network work then stay off it.
pub fn retrust_and_refresh() {
    if DialogHold::any() { return; }
    let store = with_state(|state| state.store.clone());
    // Taken before the thread starts: the Keychain dialog must not close the panel.
    let dialog = DialogHold::new();
    std::thread::spawn(move || {
        let Some(store) = store else { return };
        let trusted = tower_refresh::retrust(&store);
        drop(dialog);
        if trusted.is_ok() {
            let _ = tower_refresh::refresh_active(&store);
        }
        note("re-trust", trusted.map_or_else(Some, |readout| tower_refresh::retrust_leftover(&readout)));
    });
}

/// What a button the person pressed could not do, by name, until it works. Shown
/// in the panel, since a menu bar app has no visible standard error.
static NOTES: std::sync::Mutex<Vec<(&str, String)>> = std::sync::Mutex::new(Vec::new());

pub fn note(name: &'static str, why: Option<String>) {
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    notes.retain(|(n, _)| *n != name);
    if let Some(why) = why {
        eprintln!("tower: {name}: {why}");
        notes.push((name, why));
    }
}

pub fn notes() -> Vec<(&'static str, String)> {
    NOTES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn store() -> Option<Store> {
    with_state(|state| state.store.clone())
}

fn row_action(
    actions: &[Option<RowAction>], current: u64, revision: u64, index: usize,
) -> Option<&RowAction> {
    actions.get(index)?.as_ref().filter(|_| current == revision)
}

// The UI timer presents the result on the selected row. Never refresh the
// entire roster in response to an individual permission request.
static RETRIES: std::sync::Mutex<Vec<(String, Retry)>> = std::sync::Mutex::new(Vec::new());

// Own the checking state from before spawn. Dropping the worker on a failed
// spawn or unwinding a panic must leave the row available for another click.
struct RetryAttempt {
    account: String,
    outcome: Retry,
}

impl RetryAttempt {
    fn begin(account: &str) -> Option<Self> {
        let mut retries = RETRIES.lock().unwrap_or_else(|e| e.into_inner());
        if retries.iter().any(|(id, status)| id == account && *status != Retry::Failed) {
            return None;
        }
        retries.retain(|(id, _)| id != account);
        retries.push((account.into(), Retry::Checking));
        Some(Self { account: account.into(), outcome: Retry::Failed })
    }
}

impl Drop for RetryAttempt {
    fn drop(&mut self) {
        let mut retries = RETRIES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, status)) = retries.iter_mut().find(|(id, _)| id == &self.account) {
            *status = self.outcome;
        }
    }
}

pub(crate) fn retrust_one(revision: u64, index: usize) {
    if DialogHold::any() { return; }
    let _ = with_state(|state| {
        let Some(RowAction::Retrust(account)) = row_action(&state.actions, state.revision, revision, index)
        else { return };
        if state.store.dir.demo { return; }
        let Some(mut attempt) = RetryAttempt::begin(account) else { return };
        let store = state.store.clone();
        let dialog = DialogHold::new();
        let _ = std::thread::Builder::new().spawn(move || {
            if tower_refresh::retrust_one(&store, &attempt.account).is_ok() {
                attempt.outcome = Retry::Restored;
            }
            drop(attempt);
            drop(dialog);
        });
        render_into(state);
    });
}

pub(crate) fn copy_login(revision: u64, index: usize) {
    let _ = with_state(|state| {
        let copied = match row_action(&state.actions, state.revision, revision, index) {
            Some(RowAction::CopyLogin(text)) =>
                crate::login_command::write(&objc2_app_kit::NSPasteboard::generalPasteboard(), text),
            _ => false,
        };
        let js = NSString::from_str(&format!("window.towerCopied({copied}, {index})"));
        unsafe { state.web.view.evaluateJavaScript_completionHandler(&js, None) };
    });
}

/// Wake the existing poller. Coalesce repeat presses and never compete with
/// another refresh or wait on provider I/O on the AppKit thread.
pub(crate) fn request_refresh() {
    let _ = with_state(|state| {
        if let Err(mpsc::TrySendError::Disconnected(())) = state.refresh.try_send(()) {
            note("Refresh", Some("Restart Tower to resume checks.".into()));
        }
    });
}

// The click target for the status item and panel buttons. All state lives
// in the thread-local above; these methods are pure message forwarders.
define_class!(
    #[unsafe(super(NSObject))]
    #[name = "TowerActions"]
    struct TowerActions;

    impl TowerActions {
        #[unsafe(method(togglePanel:))]
        fn toggle_panel(&self, _sender: &NSObject) {
            toggle_panel_impl();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &NSObject) {
            quit_when_idle();
        }

        #[unsafe(method(retrust:))]
        fn retrust(&self, _sender: &NSObject) {
            retrust_and_refresh();
        }

        #[unsafe(method(forget:))]
        fn forget(&self, _sender: &NSObject) {
            // The panel's Forget button: delete every Tower-owned seat item.
            // Destructive and user-initiated, exactly the MCP forget tool's
            // semantics; keychain work stays off the main thread.
            let store = with_state(|state| state.store.clone());
            std::thread::spawn(move || {
                if let Some(store) = store {
                    if let Err(e) = tower_refresh::forget_seats(&store) {
                        eprintln!("tower: Forget did not finish: {e}");
                    }
                }
            });
        }
    }
);

impl TowerActions {
    fn new() -> Retained<Self> {
        unsafe { objc2::msg_send![Self::alloc(), init] }
    }
}

fn toggle_panel_impl() {
    let act = GATE.with(|g| g.borrow_mut().status_click(Instant::now()));
    perform(act);
}

fn toggle_from_hotkey() {
    let act = GATE.with(|g| g.borrow_mut().hotkey());
    perform(act);
}

fn perform(act: Act) {
    dispatch(act, show_panel, order_out, render_warm_panel);
}

fn dispatch(act: Act, show_panel: impl FnOnce(), order_out: impl FnOnce(), refresh: impl FnOnce()) {
    match act {
        Act::Show => {
            show_panel();
            // The hidden timer may have slept through a reset or login change.
            // Reveal the warm panel first, then re-read the local store once.
            refresh();
        }
        Act::Hide => order_out(),
        Act::Nothing => {}
    }
}

fn dismiss(why: Dismissal) {
    let around = Around { own_dialog: DialogHold::any(), pressing_status_item: pressing_status_item() };
    if GATE.with(|g| g.borrow_mut().dismiss(why, around, Instant::now())) {
        order_out();
    }
}

fn order_out() {
    if let Some(panel) = with_state(|state| state.panel.clone()) {
        panel.orderOut(None);
    }
}

/// A mouse button is down over Tower's own menu bar item.
fn pressing_status_item() -> bool {
    if NSEvent::pressedMouseButtons() == 0 {
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let frame = STATE.with(|s| {
        let state = s.try_borrow().ok()?;
        Some(state.as_ref()?.status_item.button(mtm)?.window()?.frame())
    });
    let at = NSEvent::mouseLocation();
    frame.is_some_and(|f| {
        at.x >= f.origin.x && at.x <= f.origin.x + f.size.width
            && at.y >= f.origin.y && at.y <= f.origin.y + f.size.height
    })
}

fn show_panel() {
    let panel = with_state(|state| {
        // Anchor to the status item button itself: the panel's top edge
        // sits just under the menubar, horizontally centered on the
        // button, exactly like the Swift app. Falls back to the screen
        // corner only when the button has no window yet.
        let mtm = MainThreadMarker::new().unwrap();
        let mut anchored = false;
        if let Some(button) = state.status_item.button(mtm) {
            if let Some(win) = button.window() {
                let wf = win.frame();
                let panel_size = state.panel.frame().size;
                let origin = CGPoint::new(
                    wf.origin.x + wf.size.width / 2.0 - panel_size.width / 2.0,
                    wf.origin.y - panel_size.height - 4.0,
                );
                state.panel.setFrameOrigin(origin);
                anchored = true;
            }
        }
        if !anchored {
            if let Some(screen) = objc2_app_kit::NSScreen::mainScreen(mtm) {
                let frame = screen.frame();
                let origin = CGPoint::new(
                    frame.size.width - PANEL_WIDTH - 12.0,
                    frame.size.height - state.panel.frame().size.height - 24.0,
                );
                state.panel.setFrameOrigin(origin);
            }
        }
        state.panel.clone()
    });
    let (Some(panel), Some(mtm)) = (panel, MainThreadMarker::new()) else { return };
    // As the Swift app does: an active app gets the keys, and loses key on a
    // click elsewhere.
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    panel.makeKeyAndOrderFront(None);
    GATE.with(|g| g.borrow_mut().shown());
}

/// Re-render the panel rows from the persisted store. Reads no network and
/// no keychain; the refresh thread owns those.
fn render_into(state: &mut UiState) {
    let mut feed = crate::webpanel::live_feed(&state.store);
    feed.apply_retries(&RETRIES.lock().unwrap_or_else(|e| e.into_inner()));
    let json = match serde_json::to_string(&feed) {
        Ok(j) => j,
        Err(_) => return,
    };
    if json == state.last_feed_json && feed.actions == state.actions {
        return;
    }
    state.actions = feed.actions;
    state.revision += 1;
    crate::webpanel::push_feed_json(&state.web.view, &json, state.revision);
    state.last_feed_json = json;
}

/// Send a complete feed on initial navigation and on every reveal.
/// The normal timer can still skip identical updates.
pub(crate) fn render_warm_panel() {
    let _ = with_state(|state| {
        state.last_feed_json.clear();
        render_into(state);
    });
}

/// Resize the panel to the height the page measured for itself. The width is
/// fixed by the approved design; height is content-sized because the fleet can
/// legitimately carry more lanes than the original three-seat demo. The top
/// edge stays pinned so a resize never detaches the panel from the menubar.
pub(crate) fn fit_panel_height(content_height: CGFloat) {
    let _ = with_state(|state| {
        let frame = state.panel.frame();
        let screen_height = state
            .panel
            .screen()
            .or_else(|| MainThreadMarker::new().and_then(objc2_app_kit::NSScreen::mainScreen))
            .map(|screen| screen.visibleFrame().size.height - SCREEN_PANEL_MARGIN)
            .unwrap_or(PANEL_HEIGHT);
        let max_height = screen_height.max(MIN_PANEL_HEIGHT);
        let target = content_height.clamp(MIN_PANEL_HEIGHT, max_height).ceil();
        if !target.is_finite() || frame.size.height == target {
            return;
        }
        let top = frame.origin.y + frame.size.height;
        state.panel.setFrame_display(
            CGRect::new(
                CGPoint::new(frame.origin.x, top - target),
                CGSize::new(PANEL_WIDTH, target),
            ),
            true,
        );
    });
}

fn retitle(state: &UiState, mtm: MainThreadMarker) {
    let accounts: Vec<AccountSnapshot> = state
        .store
        .load()
        .map(|o| o.accounts.into_values().collect())
        .unwrap_or_default();
    let active_email = crate::webpanel::verified_login(&state.store, tower_core::snapshot::apple_now());
    let active = accounts.iter().find(|a| {
        a.kind() == tower_core::Provider::Claude
            && !active_email.is_empty() && active_email.eq_ignore_ascii_case(&a.email)
    });
    let ahead = active
        .and_then(|a| {
            let now = tower_core::snapshot::apple_now();
            let samples = state.store.pace_samples();
            let burn = samples
                .get(&a.email)
                .and_then(|rows| tower_core::pace::burn(rows, tower_core::pace::size_of(a), now))?;
            let even = 100.0 / 5.0;
            Some(burn.five_hour_per_hour.map(|r| r > even * 1.15).unwrap_or(false))
        })
        .unwrap_or(false);
    if let Some(button) = state.status_item.button(mtm) {
        button.setTitle(&NSString::from_str(&render::menubar_title(active, ahead)));
    }
}

/// Entry point. Boots the application, installs the status item, starts the
/// store-watch timer and the background refresh loop, then runs forever.
/// The Swift app's bundle ids: the private build's and the public one's.
const SWIFT_BUNDLE_IDS: [&str; 2] = ["ai.yonatan-hq.claude-limits", "ai.yonyon.tower"];

/// Which Swift Tower runs now, by bundle id. The Swift build installed here
/// also flocks `.gui-instance.lock`, which `claim_gui` takes; an older Swift
/// build checks only bundle ids and pids, and this is the matching check.
fn swift_tower_running(live_pids: impl Fn(&str) -> Vec<i32>) -> Option<&'static str> {
    SWIFT_BUNDLE_IDS.into_iter().find(|id| !live_pids(id).is_empty())
}

fn live_pids(bundle_id: &str) -> Vec<i32> {
    let apps = objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str(bundle_id),
    );
    apps.iter()
        .filter(|app| !app.isTerminated())
        .map(|app| app.processIdentifier())
        .filter(|pid| *pid != std::process::id() as i32)
        .collect()
}

pub fn run(store: Store) -> Result<(), String> {
    // A demo store shares no seat and no file with the real app, so the demo
    // panel may run beside it.
    if let Some(id) = swift_tower_running(live_pids).filter(|_| !store.dir.demo) {
        eprintln!("the Swift Tower ({id}) is running; tower-rs is already running in its place");
        return Ok(());
    }
    // Two menu bar apps would poll and renew twice. Being the second one is a
    // clean end, not a failure: launchd restarts a login item only on failure.
    let _instance = match store.claim_gui() {
        tower_store::GuiClaim::Busy => {
            eprintln!("tower-rs is already running in the menu bar");
            return Ok(());
        }
        tower_store::GuiClaim::Held(locks) => locks,
        tower_store::GuiClaim::Failed(why) => return Err(format!("cannot take the instance lock: {why}")),
    };
    let mtm = MainThreadMarker::new().ok_or("the UI must boot on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
    let actions = TowerActions::new();
    if let Some(button) = status_item.button(mtm) {
        button.setTitle(&NSString::from_str("⌂ --"));
        // Target/action is unsafe in the bindings because a dangling target
        // is a use-after-free; actions is a static-lifetime class instance
        // retained by the button for the life of the process.
        unsafe {
            button.setTarget(Some(&actions));
            button.setAction(Some(objc2::sel!(togglePanel:)));
        }
    }

    let panel = StatusPanel::new(
        mtm,
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(PANEL_WIDTH, PANEL_HEIGHT)),
        dismiss,
    );
    panel.setTitle(&NSString::from_str(""));
    panel.setTitlebarAppearsTransparent(true);

    let web = crate::webpanel::new_web_panel(mtm);
    web.view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    panel.contentView().unwrap().addSubview(&web.view);

    let (refresh, requests) = mpsc::sync_channel(1);
    STATE.with(|s| {
        *s.borrow_mut() = Some(UiState {
            refresh,
            panel: panel.clone(),
            status_item: status_item.clone(),
            web,
            store: store.clone(),
            last_feed_json: String::new(),
            revision: 0,
            actions: Vec::new(),
        });
    });

    // Clicks delivered to other apps. A panel that never became key loses
    // nothing on such a click, so focus loss alone does not cover it. Mouse
    // events need no permission; Tower's own windows are never reported.
    let outside = block2::RcBlock::new(|_event: core::ptr::NonNull<NSEvent>| dismiss(Dismissal::OutsideClick));
    let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
        &outside,
    );
    if monitor.is_none() {
        note("outside click", Some("a click outside may not close the panel: macOS refused the monitor".into()));
    }
    let chord = crate::hotkey::chord(store.dir.demo);
    match crate::hotkey::register(chord, toggle_from_hotkey) {
        Ok(()) => eprintln!("tower: hotkey {} registered", chord.name),
        Err(why) => note("hotkey", Some(why)),
    }

    // First paint before the loop starts.
    let _ = with_state(|state| {
        retitle(state, mtm);
    });

    // The store watch: cheap re-render ticks. Reads files only. Hidden ticks
    // are intentional: the page stays warm, so opening is a reveal rather than
    // a first render. The page itself skips a feed whose JSON did not change.
    let tick = block2::RcBlock::new(move |_timer: core::ptr::NonNull<NSTimer>| {
        let _ = with_state(|state| {
            retitle(state, mtm);
            render_into(state);
        });
    });
    let timer = unsafe {
        NSTimer::timerWithTimeInterval_repeats_block(5.0, true, &tick)
    };
    unsafe {
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, objc2_foundation::NSDefaultRunLoopMode);
    }

    // The refresh loop: keychain and network on a background thread, the
    // atomic store file as the only handoff. Never touches AppKit.
    let refresh_store = store.clone();
    std::thread::spawn(move || loop {
        if !refresh_store.dir.demo {
            RETRIES.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, status)| *status == Retry::Checking);
            let report = tower_refresh::refresh_all(&refresh_store);
            note("Refresh", (!report.warnings.is_empty()).then(|| report.warnings.join(" ")).or_else(|| {
                report.error.map(|_| "Couldn’t update Claude. Showing the last reading.".into())
            }));
        }
        if requests.recv_timeout(POLL_INTERVAL) == Err(mpsc::RecvTimeoutError::Disconnected) {
            break;
        }
    });
    app.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retrust_worker_panic_leaves_the_row_retryable() {
        let account = "worker@example.invalid";
        let attempt = RetryAttempt::begin(account).unwrap();
        let worker = std::thread::spawn(move || {
            let _attempt = attempt;
            panic!("invented worker failure");
        });
        assert!(worker.join().is_err());
        let mut retry = RetryAttempt::begin(account).expect("a panic must release the checking row");
        retry.outcome = Retry::Restored;
        drop(retry);
        let mut rows = RETRIES.lock().unwrap_or_else(|e| e.into_inner());
        let index = rows.iter().position(|(id, _)| id == account).unwrap();
        assert_eq!(rows.remove(index).1, Retry::Restored);
    }

    #[test]
    fn retrust_one_rejects_stale_or_unknown_row_indices() {
        let actions = [
            None,
            Some(RowAction::Retrust("desk@example.invalid".into())),
            Some(RowAction::CopyLogin("claude auth login".into())),
        ];
        assert_eq!(row_action(&actions, 5, 5, 1), actions[1].as_ref());
        assert!(row_action(&actions, 5, 4, 1).is_none());
        assert!(row_action(&actions, 5, 5, 0).is_none());
        assert!(row_action(&actions, 5, 5, usize::MAX).is_none());
        assert!(matches!(row_action(&actions, 5, 5, 2), Some(RowAction::CopyLogin(_))));
    }

    #[test]
    fn opening_rechecks_the_feed_once_after_showing_the_warm_panel() {
        use std::cell::RefCell;
        let calls = RefCell::new(Vec::new());
        for action in [super::Act::Show, super::Act::Hide, super::Act::Nothing] {
            super::dispatch(action,
                || calls.borrow_mut().push("show"),
                || calls.borrow_mut().push("hide"),
                || calls.borrow_mut().push("refresh"),
            );
        }
        assert_eq!(calls.into_inner(), ["show", "refresh", "hide"]);
    }

    #[test]
    fn either_swift_build_keeps_the_rust_app_from_starting() {
        assert_eq!(swift_tower_running(|_| vec![]), None);
        assert_eq!(swift_tower_running(|id| if id == "ai.yonyon.tower" { vec![42] } else { vec![] }), Some("ai.yonyon.tower"));
        assert_eq!(
            swift_tower_running(|id| if id == "ai.yonatan-hq.claude-limits" { vec![7] } else { vec![] }),
            Some("ai.yonatan-hq.claude-limits")
        );
    }
}
