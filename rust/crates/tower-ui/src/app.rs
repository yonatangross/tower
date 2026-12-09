//! The AppKit shell. Deliberately thin: every row is a monospaced text
//! field whose contents come from render.rs, and the only state handoff
//! between the UI and the refresh machinery is the atomic store file, so
//! no background thread ever touches AppKit and nothing needs marshaling
//! onto the main thread.

use std::cell::RefCell;
use std::sync::mpsc;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::{define_class, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSFont, NSPanel,
    NSStatusBar, NSTextField, NSWindowStyleMask,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSRect, NSRunLoop, NSString, NSTimer};
use tower_core::AccountSnapshot;
use tower_store::Store;

use crate::render;

const PANEL_WIDTH: CGFloat = 320.0;
const ROW_HEIGHT: CGFloat = 15.0;
const PAD: CGFloat = 10.0;

struct UiState {
    panel: Retained<NSPanel>,
    status_item: Retained<objc2_app_kit::NSStatusItem>,
    rows: Vec<Retained<NSTextField>>,
    retrust_button: Retained<objc2_app_kit::NSButton>,
    forget_button: Retained<objc2_app_kit::NSButton>,
    store: Store,
    visible: bool,
}

thread_local! {
    static STATE: RefCell<Option<UiState>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut UiState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut borrow = s.borrow_mut();
        borrow.as_mut().map(f)
    })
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
            std::process::exit(0);
        }

        #[unsafe(method(retrust:))]
        fn retrust(&self, _sender: &NSObject) {
            // The one place a dialog may appear, matching the panel's own
            // re-trust button semantics: interaction allowed, user-initiated.
            std::thread::spawn(|| {
                let _ = tower_keychain::seats::read_seats(true);
            });
        }

        #[unsafe(method(forget:))]
        fn forget(&self, _sender: &NSObject) {
            // The panel's Forget button: delete every Tower-owned seat item.
            // Destructive and user-initiated, exactly the MCP forget tool's
            // semantics; keychain work stays off the main thread.
            std::thread::spawn(|| {
                let Ok(readout) = tower_keychain::seats::read_seats(false) else { return };
                let mut coords: Vec<(String, String)> = readout
                    .records
                    .iter()
                    .map(|r| (r.service.clone(), r.account.clone()))
                    .collect();
                for u in &readout.unreadable {
                    coords.push((u.service.clone(), u.account.clone()));
                }
                coords.sort();
                coords.dedup();
                for (service, account) in coords {
                    let _ = tower_keychain::seats::remove_seat(&service, &account, tower_keychain::seats::OWNERSHIP_MARKER);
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
    let _ = with_state(|state| {
        if state.visible {
            state.panel.orderOut(None);
            state.visible = false;
        } else {
            render_into(state);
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
            state.panel.makeKeyAndOrderFront(None);
            state.visible = true;
        }
    });
}

/// Re-render the panel rows from the persisted store. Reads no network and
/// no keychain; the refresh thread owns those.
fn render_into(state: &mut UiState) {
    let now = tower_core::snapshot::apple_now();
    let accounts: Vec<AccountSnapshot> = state
        .store
        .load()
        .map(|o| o.accounts.into_values().collect())
        .unwrap_or_default();

    let active_email = tower_keychain::login_account_name();
    let samples = state.store.pace_samples();
    let mut lines: Vec<String> = Vec::new();
    let mut claude_rows: Vec<String> = Vec::new();
    let mut provider_rows: Vec<String> = Vec::new();
    for a in &accounts {
        match a.kind() {
            tower_core::Provider::Claude => {
                let active = active_email
                    .as_deref()
                    .map(|e| e.eq_ignore_ascii_case(&a.email))
                    .unwrap_or(false);
                let burn = samples
                    .get(&a.email)
                    .and_then(|rows| tower_core::pace::burn(rows, tower_core::pace::size_of(a), now));
                claude_rows.extend(render::seat_rows(a, active, burn.as_ref(), now));
                claude_rows.push(String::new());
            }
            other => {
                let _ = other;
                provider_rows.extend(render::provider_row(a, now));
            }
        }
    }
    if claude_rows.is_empty() && provider_rows.is_empty() {
        lines.push("sign in with /login and Tower starts watching".to_string());
    } else {
        lines.extend(claude_rows);
        if !provider_rows.is_empty() {
            lines.push("──────────────────────────────────────────".to_string());
            lines.extend(provider_rows);
        }
    }
    lines.push("──────────────────────────────────────────".to_string());
    lines.push(String::new());

    // Grow or shrink the row pool to the line count, then reframe the panel.
    let mtm = MainThreadMarker::new().unwrap();
    while state.rows.len() < lines.len() {
        let field = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        let font = NSFont::monospacedSystemFontOfSize_weight(11.0, 0.0);
        field.setFont(Some(&font));
        field.setTextColor(Some(&NSColor::labelColor()));
        state.panel.contentView().unwrap().addSubview(&field);
        state.rows.push(field);
    }
    let height = lines.len() as CGFloat * ROW_HEIGHT + PAD * 2.0;
    for (i, row) in state.rows.iter().enumerate() {
        if i < lines.len() {
            row.setStringValue(&NSString::from_str(&lines[i]));
            row.setHidden(false);
            let y = height - PAD - (i as CGFloat + 1.0) * ROW_HEIGHT;
            row.setFrame(NSRect::new(CGPoint::new(PAD, y), CGSize::new(PANEL_WIDTH - PAD * 2.0, ROW_HEIGHT)));
        } else {
            row.setHidden(true);
        }
    }
    let frame = state.panel.frame();
    state.panel.setFrame_display(
        NSRect::new(frame.origin, CGSize::new(PANEL_WIDTH, height)),
        true,
    );
    // Real buttons in the footer row, right-aligned: retrust then forget,
    // matching the approved controls line. Fixed size, bottom padding.
    let bw = 76.0;
    let bh = 20.0;
    state.forget_button.setFrame(NSRect::new(
        CGPoint::new(PANEL_WIDTH - PAD - bw, 4.0),
        CGSize::new(bw, bh),
    ));
    state.retrust_button.setFrame(NSRect::new(
        CGPoint::new(PANEL_WIDTH - PAD - bw * 2.0 - 6.0, 4.0),
        CGSize::new(bw, bh),
    ));
}

/// The menubar title, recomputed on every tick from the persisted store.
fn retitle(state: &UiState, mtm: MainThreadMarker) {
    let accounts: Vec<AccountSnapshot> = state
        .store
        .load()
        .map(|o| o.accounts.into_values().collect())
        .unwrap_or_default();
    let active_email = tower_keychain::login_account_name();
    let active = accounts.iter().find(|a| {
        a.kind() == tower_core::Provider::Claude
            && active_email
                .as_deref()
                .map(|e| e.eq_ignore_ascii_case(&a.email))
                .unwrap_or(false)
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
pub fn run(store: Store) -> Result<(), String> {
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

    let style = NSWindowStyleMask::NonactivatingPanel
        | NSWindowStyleMask::Titled
        | NSWindowStyleMask::FullSizeContentView;
    // The mtm-gated alloc is what keeps construction on the main thread.
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(PANEL_WIDTH, 200.0)),
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setFloatingPanel(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setTitle(&NSString::from_str(""));
    panel.setTitlebarAppearsTransparent(true);

    let retrust_button = unsafe {
        objc2_app_kit::NSButton::buttonWithTitle_target_action(
            &NSString::from_str("retrust…"),
            Some(&actions),
            Some(objc2::sel!(retrust:)),
            mtm,
        )
    };
    let forget_button = unsafe {
        objc2_app_kit::NSButton::buttonWithTitle_target_action(
            &NSString::from_str("forget…"),
            Some(&actions),
            Some(objc2::sel!(forget:)),
            mtm,
        )
    };
    for b in [&retrust_button, &forget_button] {
        b.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(10.0, 0.0)));
        panel.contentView().unwrap().addSubview(b);
    }

    STATE.with(|s| {
        *s.borrow_mut() = Some(UiState {
            panel: panel.clone(),
            status_item: status_item.clone(),
            rows: Vec::new(),
            retrust_button,
            forget_button,
            store: store.clone(),
            visible: false,
        });
    });

    // First paint before the loop starts.
    let _ = with_state(|state| {
        retitle(state, mtm);
    });

    // The store watch: cheap re-render ticks. Reads files only.
    let tick = block2::RcBlock::new(move |_timer: core::ptr::NonNull<NSTimer>| {
        let _ = with_state(|state| {
            retitle(state, mtm);
            if state.visible {
                render_into(state);
            }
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
        let report = tower_refresh::refresh_active(&refresh_store);
        let _ = report;
        std::thread::sleep(Duration::from_secs(60));
    });

    // Silence unused-import warnings in builds where some pieces are cfg'd.
    let _ = mpsc::channel::<()>();
    app.run();
    Ok(())
}
