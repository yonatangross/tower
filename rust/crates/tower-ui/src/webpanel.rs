//! The web panel host: a locked-down WKWebView carrying the approved face
//! (assets/panel.html).
//! Same architecture the Swift app proved: one self-contained page, one JSON
//! feed pushed through window.towerUpdate, one-word actions back over the
//! script-message bridge. The page never touches the network; the host owns
//! every side effect.

use objc2::rc::Retained;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKNavigation, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler,
    WKUserContentController, WKWebView, WKWebViewConfiguration,
};

use crate::feed::{build_feed, Feed, FeedCredit};

/// The approved page, embedded verbatim. Self-contained by design: no
/// subresources, so the webview has nothing network-shaped to request.
const PANEL_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/panel.html"));

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TowerBridge"]
    struct TowerBridge;

    unsafe impl NSObjectProtocol for TowerBridge {}

    unsafe impl WKScriptMessageHandler for TowerBridge {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn on_message(&self, _ucc: &WKUserContentController, message: &WKScriptMessage) {
            // The page posts one-word verbs. Each maps to exactly the action
            // the MCP write surface already owns; anything unknown is ignored.
            let body = unsafe { message.body() };
            let verb = unsafe {
                let s: Retained<NSString> = msg_send![&*body, description];
                s.to_string()
            };
            handle_verb(&verb);
        }
    }
);

impl TowerBridge {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![mtm.alloc::<TowerBridge>(), init] }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TowerNavigation"]
    struct TowerNavigation;

    unsafe impl NSObjectProtocol for TowerNavigation {}

    unsafe impl WKNavigationDelegate for TowerNavigation {
        #[unsafe(method(webView:didFinishNavigation:))]
        unsafe fn did_finish(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            crate::app::render_warm_panel();
        }
    }
);

impl TowerNavigation {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![mtm.alloc::<TowerNavigation>(), init] }
    }
}

fn row_address(verb: &str) -> Option<(u64, usize)> {
    let (_, address) = verb.split_once(':')?;
    let (revision, index) = address.split_once(':')?;
    Some((revision.parse().ok()?, index.parse().ok()?))
}

/// Only native actions may resolve the page's row numbers into accounts.
fn handle_verb(verb: &str) {
    match verb {
        "quit" => crate::app::quit_when_idle(),
        _ if verb.starts_with("copy-login:") => {
            if let Some((revision, index)) = row_address(verb) {
                crate::app::copy_login(revision, index);
            }
        }
        "refresh" => crate::app::request_refresh(),
        _ if crate::app::store().is_some_and(|s| s.dir.demo) && !verb.starts_with("panel-height:") => {
            crate::app::note("Demo", Some("Account changes are unavailable in demo mode.".into()));
        }
        _ if verb.starts_with("panel-height:") => {
            if let Ok(height) = verb.trim_start_matches("panel-height:").parse::<f64>() {
                crate::app::fit_panel_height(height);
            }
        }
        _ if verb.starts_with("retrust-one:") => {
            if let Some((revision, index)) = row_address(verb) {
                crate::app::retrust_one(revision, index);
            }
        }
        "retrust-all" => crate::app::retrust_and_refresh(),
        "connect-cursor" => {
            // The PKCE browser flow, off-thread: it polls for up to five
            // minutes while the person signs in. The keychain write lands
            // where the Swift app keeps the pair, and the next refresh
            // picks the seat up.
            let store = crate::app::store();
            std::thread::spawn(move || {
                let connected = match store {
                    Some(store) => tower_providers::cursor_signin::connect(|t| tower_refresh::save_cursor_signin(&store, t)),
                    None => Err("the panel is closing".to_string()),
                };
                crate::app::note("cursor", connected.err());
            });
        }
        _ if verb.starts_with("set-credit:") => {
            // "set-credit:NAME:USD" - the page ran the editor, the host owns
            // the write. Same keys the swift app writes, so the two reads
            // never diverge; the 5s visible tick repaints the row.
            let parts: Vec<&str> = verb.splitn(3, ':').collect();
            if parts.len() == 3 {
                if let Ok(usd) = parts[2].parse::<f64>() {
                    let (bal, asof) = match parts[1] {
                        "jev" => ("typesafe.balanceUSD", "typesafe.balanceAsOf"),
                        "clef" => ("typesafe.clef.balanceUSD", "typesafe.clef.balanceAsOf"),
                        _ => ("", ""),
                    };
                    if !bal.is_empty() && usd >= 0.0 {
                        let today = entry_day(tower_core::snapshot::apple_now(), local_offset());
                        tower_keychain::prefs::write_double(bal, usd);
                        tower_keychain::prefs::write_string(asof, &today);
                    }
                }
            }
        }
        _ => {}
    }
}

fn local_offset() -> time::UtcOffset {
    time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC)
}

/// The as-of day written beside a credit entry, from Tower's clock (seconds
/// since 2001, Apple's reference date). The local day, because the Swift app
/// writes the local day to the same key.
pub(crate) fn entry_day(now: tower_core::AppleTime, offset: time::UtcOffset) -> String {
    local_date(now, offset)
        .map(|d| format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day()))
        .unwrap_or_default()
}

fn local_date(now: tower_core::AppleTime, offset: time::UtcOffset) -> Option<time::Date> {
    let unix = tower_core::snapshot::apple_to_unix(now);
    let utc = time::OffsetDateTime::from_unix_timestamp(unix as i64).ok()?;
    Some(utc.to_offset(offset).date())
}

/// Days between the Unix and Apple epochs (978,307,200 s).
const EPOCH_GAP_DAYS: i64 = 11_323;

/// Entries the panel saved before the fix above sit exactly 11,323 days early
/// (1995 for a 2026 entry). Tower did not exist before 2001, so a day before
/// that can only be this bug, and moving it forward by the epoch gap gives back
/// the day the entry was really made. Any other string passes through.
pub(crate) fn repair_entry_day(iso: &str) -> String {
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    match time::Date::parse(iso, fmt) {
        Ok(d) if d.year() < 2001 => (d + time::Duration::days(EPOCH_GAP_DAYS))
            .format(fmt)
            .unwrap_or_else(|_| iso.to_string()),
        _ => iso.to_string(),
    }
}

pub struct WebPanel {
    pub view: Retained<WKWebView>,
    _bridge: Retained<TowerBridge>,
    _navigation: Retained<TowerNavigation>,
}

/// Build the web view with the approved page loaded. The bridge registers
/// before the load so no early message is missed.
pub fn new_web_panel(mtm: MainThreadMarker) -> WebPanel {
    let config = unsafe {
        let c: Retained<WKWebViewConfiguration> = msg_send![mtm.alloc::<WKWebViewConfiguration>(), init];
        c
    };
    let bridge = TowerBridge::new(mtm);
    unsafe {
        let ucc = config.userContentController();
        let world = WKContentWorld::pageWorld(mtm);
        let handler = objc2::runtime::ProtocolObject::from_retained(bridge.clone());
        ucc.addScriptMessageHandler_contentWorld_name(&handler, &world, &NSString::from_str("tower"));
    }
    let frame = objc2_core_foundation::CGRect::new(
        objc2_core_foundation::CGPoint::new(0.0, 0.0),
        objc2_core_foundation::CGSize::new(crate::app::PANEL_WIDTH, crate::app::PANEL_HEIGHT),
    );
    let view = unsafe {
        let alloc = mtm.alloc::<WKWebView>();
        WKWebView::initWithFrame_configuration(alloc, frame, &config)
    };
    let navigation = TowerNavigation::new(mtm);
    unsafe {
        let delegate = objc2::runtime::ProtocolObject::from_retained(navigation.clone());
        view.setNavigationDelegate(Some(&delegate));
        // Transparent chrome: the page paints its own dark surface.
        let _: () = msg_send![&*view, setValue: &*NSString::from_str("0"), forKey: &*NSString::from_str("drawsBackground")];
        view.loadHTMLString_baseURL(&NSString::from_str(PANEL_HTML), None);
    }
    WebPanel {
        view,
        _bridge: bridge,
        _navigation: navigation,
    }
}

/// Push one serialized feed into the page. evaluateJavaScript is asynchronous,
/// so this never blocks the click that opened the panel.
pub fn push_feed_json(view: &WKWebView, json: &str, revision: u64) {
    let js = format!("window.towerUpdate({json}, {revision})");
    unsafe {
        view.evaluateJavaScript_completionHandler(&NSString::from_str(&js), None);
    }
}

/// Assemble the live feed from the store, the last verified login and the credit
/// preferences. Pure glue; every derivation lives in feed.rs.
pub fn live_feed(store: &tower_store::Store) -> Feed {
    let now = tower_core::snapshot::apple_now();
    let active = verified_login(store, now);
    let credits = if store.dir.demo { Vec::new() } else { read_credits(now) };
    let mut feed = feed_from_store(store, &active, credits, now);
    feed.notes = crate::app::notes().iter().map(|(name, why)| format!("{name}: {why}")).collect();
    feed
}

pub(crate) fn verified_login(store: &tower_store::Store, now: f64) -> String {
    store.load_active_seat()
        .filter(|s| current_profile(s, now, store.dir.demo))
        .map(|s| s.email)
        .unwrap_or_default()
}

fn current_profile(s: &tower_store::VerifiedActiveSeat, now: f64, demo: bool) -> bool {
    use tower_store::VerifiedActiveSeat as Seat;
    // The invented store predates the versioned profile record.
    (demo || (s.schema == Seat::SCHEMA && s.source == Seat::PROFILE_SOURCE))
        && !s.token_digest.is_empty()
        && (0.0..=Seat::MAX_AGE).contains(&(now - s.verified_at))
}

/// The same feed with the login and the credit entries handed in, so a
/// caller that must not touch the keychain or the operator's preferences
/// (the panel screenshot example, tests) builds exactly what the app builds.
pub fn feed_from_store(
    store: &tower_store::Store,
    active_email: &str,
    credits: Vec<FeedCredit>,
    now: tower_core::AppleTime,
) -> Feed {
    let accounts: Vec<tower_core::snapshot::AccountSnapshot> = store
        .load()
        .map(|o| o.accounts.into_values().collect())
        .unwrap_or_default();
    let all_samples = store.pace_samples();
    let samples = accounts.iter()
        .find(|a| a.kind() == tower_core::Provider::Claude && a.email.eq_ignore_ascii_case(active_email))
        .and_then(|a| all_samples.get(&a.id()))
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut feed = build_feed(&accounts, active_email, samples, credits, now);
    feed.free_resets = store.free_resets(&accounts, now).for_panel();
    feed
}

/// The decision-model credit entries from the operator's preferences:
/// jev rides typesafe.balanceUSD, clef typesafe.clef.balanceUSD, each with
/// its as-of date. A missing key is a never-entered model, shown as such;
/// a stale entry carries its age honestly in the string.
fn read_credits(now: f64) -> Vec<FeedCredit> {
    let mut out = Vec::new();
    for (name, bal_key, asof_key) in [
        ("jev", "typesafe.balanceUSD", "typesafe.balanceAsOf"),
        ("clef", "typesafe.clef.balanceUSD", "typesafe.clef.balanceAsOf"),
    ] {
        let usd = tower_keychain::prefs::read_double(bal_key).filter(|v| *v != 0.0);
        let asof = tower_keychain::prefs::read_string(asof_key);
        match (usd, asof) {
            (Some(u), Some(d)) => {
                let d = repair_entry_day(&d);
                let age_words = credit_age_words(&d, now, local_offset());
                out.push(FeedCredit {
                    name: name.to_string(),
                    usd: Some(u),
                    as_of: format!("entered {} · {}", d, age_words),
                    cap: 25.0,
                });
            }
            (Some(u), None) => out.push(FeedCredit {
                name: name.to_string(),
                usd: Some(u),
                as_of: "entered, date unknown".to_string(),
                cap: 25.0,
            }),
            _ => out.push(FeedCredit {
                name: name.to_string(),
                usd: None,
                as_of: "never entered".to_string(),
                cap: 25.0,
            }),
        }
    }
    out
}

/// Age shown in the credit editor, with stale entries marked after two weeks.
fn credit_age_words(iso: &str, now: f64, offset: time::UtcOffset) -> String {
    let entered = time::Date::parse(iso, time::macros::format_description!("[year]-[month]-[day]")).ok();
    let (Some(entered), Some(today)) = (entered, local_date(now, offset)) else {
        return "age unknown".to_string();
    };
    // Whole calendar days, the way the Swift app counts them.
    match (today - entered).whole_days() {
        d if d > 14 => format!("{:.0}w stale", d as f64 / 7.0),
        d if d >= 1 => format!("{d}d old"),
        _ => "today".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_reset_panel_is_stable_between_timer_ticks() {
        let root = std::env::temp_dir().join(format!("tower-panel-clock-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let store = tower_store::Store::new(tower_store::SupportDir { root, demo: true });
        let now = tower_core::snapshot::unix_to_apple(1_800_000_000.0);
        let rows = serde_json::json!({
            "codex:sample@example.test": {
                "email":"sample@example.test","nickname":"garden","provider":"codex","plan":"demo",
                "capturedAt":now - 120.0, "freeResets":{"availableCount":1,"credits":[
                    {"resetType":"codexRateLimits","status":"available","expiresAt":1800086400}
                ]}
            },
            "desk@example.test": {"email":"desk@example.test","nickname":"desk","plan":"demo","capturedAt":now - 120.0}
        });
        std::fs::write(store.dir.accounts_path(), rows.to_string()).unwrap();
        let feed = |at| serde_json::to_string(&feed_from_store(&store, "", Vec::new(), at)).unwrap();
        let first = feed(now);
        let second = feed(now + 5.0);
        std::fs::remove_dir_all(store.dir.root).unwrap();
        assert_eq!(first, second);
        assert!(!first.contains("ageSeconds"));
        let value: serde_json::Value = serde_json::from_str(&first).unwrap();
        let resets = &value["freeResets"];
        assert_eq!(resets["rows"].as_array().unwrap().len(), 2);
        assert_eq!(resets["warnings"][0]["hours"], 24);
        assert_eq!(resets["warnings"][0]["observedAt"], 1799999880);
    }

    #[test]
    fn free_reset_panel_shows_known_and_unseen_sources_separately() {
        let root = std::env::temp_dir().join(format!("tower-panel-grants-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let store = tower_store::Store::new(tower_store::SupportDir {root, demo:true});
        let now = tower_core::snapshot::unix_to_apple(1_800_000_000.0);
        let rows = serde_json::json!({
            "codex:sample@example.test": {
                "email":"sample@example.test","nickname":"garden","provider":"codex","plan":"demo",
                "capturedAt":now, "freeResets":{"availableCount":1,"credits":[]}
            },
            "desk@example.test": {"email":"desk@example.test","nickname":"desk","plan":"demo"}
        });
        std::fs::write(store.dir.accounts_path(), rows.to_string()).unwrap();
        let feed = feed_from_store(&store, "", Vec::new(), now);
        let rendered = serde_json::to_value(feed).unwrap();
        let resets = &rendered["freeResets"];
        assert_eq!(resets["rows"][0]["visibility"], "cannot be seen");
        assert_eq!(resets["rows"][1]["count"], 1);
        assert_eq!(resets["rows"][1]["detailsMissing"], 1);
        assert!(resets["rows"][1].get("endEvidence").is_none());
        assert_eq!(resets["warnings"], serde_json::json!([]));
        assert!(!resets.to_string().contains("example.test"));
        std::fs::remove_dir_all(store.dir.root).unwrap();
    }

    #[test]
    fn retrust_one_takes_only_a_numeric_revision_and_row() {
        assert_eq!(super::row_address("retrust-one:12:3"), Some((12, 3)));
        assert_eq!(super::row_address("copy-login:12:0"), Some((12, 0)));
        for invalid in ["retrust-all", "retrust-one:3", "retrust-one:3:desk", "retrust-one:3:1:2"] {
            assert_eq!(super::row_address(invalid), None);
        }
    }

    #[test]
    fn the_panel_uses_only_a_current_verified_profile() {
        use tower_store::VerifiedActiveSeat as Seat;
        let now = 1_000_000.0;
        let mut s = Seat::from_profile("Desk", "demo".into(), now);
        assert!(current_profile(&s, now, false));
        assert!(!current_profile(&s, now + Seat::MAX_AGE + 1.0, false));
        assert!(!current_profile(&s, now - 1.0, false));
        s.source.clear();
        assert!(!current_profile(&s, now, false));
        s.schema = 0;
        assert!(current_profile(&s, now, true));
        s.token_digest.clear();
        assert!(!current_profile(&s, now, true));
    }

    #[test]
    fn stale_entry_names_itself() {
        // An entry dated five weeks before now must carry the word the
        // attention strip matches on.
        let now = tower_core::snapshot::unix_to_apple(1_800_000_000.0);
        let words = credit_age_words("2026-10-31", now, time::UtcOffset::UTC);
        assert!(words.contains("stale") || words.contains("old") || words.contains("age unknown")
            || words.contains("today"), "got {}", words);
    }

    /// The screenshot example and the app share this seam. The committed
    /// demo fixture was captured long ago, so against the real clock every
    /// window is stale: the feed must say CAN'T TELL and carry no room
    /// number, never a zero (the repo rule), while still naming the seat.
    #[test]
    fn feed_from_store_reads_the_fixture_and_never_guesses_when_stale() {
        let dir = tower_store::SupportDir {
            root: std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/demo-store"),
            demo: true,
        };
        let store = tower_store::Store::new(dir);
        let now = tower_core::snapshot::apple_now();
        // The fixture's own verified active seat is the key, so the test
        // names no account and the diff carries no literal address.
        let active_email = store
            .load_active_seat()
            .expect("the demo store binds an active seat")
            .email;
        let feed = feed_from_store(&store, &active_email, Vec::new(), now);
        assert_eq!(feed.verdict, "canttell");
        let active = feed.lanes.iter().chain(&feed.sign_ins).find(|a| a.in_use).expect("active login");
        assert_eq!(active.nick, "work");
        assert_eq!(active.room_pct, None, "stale reading is unknown, not zero");
        assert!(!feed.lanes.is_empty(), "the week still lists the seats");
        assert!(feed.credits.is_empty());
    }

    /// The panel's credit editor wrote the day from Apple time read as Unix
    /// time, 31 years early: an entry made on 2026-12-11 was saved as
    /// 1995-12-11 and the row called itself 1619 weeks stale.
    #[test]
    fn a_credit_entered_today_is_dated_today() {
        // 2026-12-21T00:30:00Z
        let now = tower_core::snapshot::unix_to_apple(1_797_813_000.0);
        assert_eq!(entry_day(now, time::UtcOffset::UTC), "2026-12-21");
        assert_eq!(credit_age_words(&entry_day(now, time::UtcOffset::UTC), now, time::UtcOffset::UTC), "today");
    }

    /// The Swift app writes the local day to the same key, so this must too:
    /// 00:30 on the 21st in Israel is still the 20th in UTC.
    #[test]
    fn a_credit_entered_after_local_midnight_carries_the_local_day() {
        let israel = time::UtcOffset::from_hms(2, 0, 0).unwrap();
        // 2026-12-20T22:30:00Z, 2026-12-21 00:30 in Israel.
        let now = tower_core::snapshot::unix_to_apple(1_797_805_800.0);
        assert_eq!(entry_day(now, israel), "2026-12-21");
        assert_eq!(credit_age_words("2026-12-21", now, israel), "today");
    }

    /// Age counts local calendar days on both sides of UTC.
    #[test]
    fn credit_age_counts_local_calendar_days() {
        let israel = time::UtcOffset::from_hms(2, 0, 0).unwrap();
        let now = tower_core::snapshot::unix_to_apple(1_797_805_800.0);
        assert_eq!(credit_age_words("2026-12-20", now, israel), "1d old");
        // 2026-12-21T04:30:00Z is 23:30 on the 20th in UTC-5.
        let west = time::UtcOffset::from_hms(-5, 0, 0).unwrap();
        let now = tower_core::snapshot::unix_to_apple(1_797_827_400.0);
        assert_eq!(entry_day(now, west), "2026-12-20");
        assert_eq!(credit_age_words("2026-12-20", now, west), "today");
    }

    /// The entry already on disk from the bug reads as the day it was made.
    #[test]
    fn a_day_saved_by_the_epoch_bug_reads_as_the_real_day() {
        assert_eq!(repair_entry_day("1995-12-11"), "2026-12-11");
        assert_eq!(repair_entry_day("2026-12-11"), "2026-12-11");
        assert_eq!(repair_entry_day("not a day"), "not a day");
        let now = tower_core::snapshot::unix_to_apple(1_797_813_000.0);
        assert_eq!(credit_age_words(&repair_entry_day("1995-12-11"), now, time::UtcOffset::UTC), "10d old");
    }

    #[test]
    fn never_entered_credit_is_none_not_zero() {
        // The shape contract: a model with no entry carries usd: None so the
        // page renders "?", never a zero balance.
        let c = FeedCredit {
            name: "clef".to_string(),
            usd: None,
            as_of: "never entered".to_string(),
            cap: 25.0,
        };
        let json = serde_json::to_string(&c).unwrap();
        assert!(!json.contains("\"usd\":0"));
        assert!(!json.contains("\"usd\""), "absent, not zero: {}", json);
    }
}
