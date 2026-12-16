//! Prints the panel feed JSON for the invented demo store, the exact object
//! the app pushes into assets/panel.html through window.towerUpdate.
//!
//!   python3 scripts/demo-store.py /tmp/tower-demo --pi
//!   TOWER_DEMO=1 TOWER_SUPPORT_DIR=/tmp/tower-demo \
//!     cargo run -q -p tower-ui --example panel_feed
//!
//! Demo mode only: it reads no Keychain item, no preference and no network,
//! and the credit rows are invented here. rust/scripts/panel-shot.sh renders
//! the result to a PNG.

use tower_store::{Store, SupportDir};
use tower_ui::feed::FeedCredit;

fn main() {
    let dir = match SupportDir::resolve(|k| std::env::var(k).ok()) {
        Ok(d) if d.demo => d,
        Ok(_) => {
            eprintln!("panel_feed: refusing to run against a real store; set TOWER_DEMO=1 and TOWER_SUPPORT_DIR");
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("panel_feed: {e}");
            std::process::exit(2);
        }
    };
    let store = Store::new(dir);
    let now = tower_core::snapshot::apple_now();
    let active = store.load_active_seat().map(|s| s.email).unwrap_or_default();
    // Invented credit entries: one fresh, one never entered (shown as "?").
    let credits = vec![
        FeedCredit {
            name: "jev".to_string(),
            usd: Some(18.40),
            as_of: "entered 2026-12-14 · 2 days ago".to_string(),
            cap: 25.0,
        },
        FeedCredit {
            name: "clef".to_string(),
            usd: None,
            as_of: "never entered".to_string(),
            cap: 25.0,
        },
    ];
    let feed = tower_ui::webpanel::feed_from_store(&store, &active, credits, now);
    println!("{}", serde_json::to_string(&feed).expect("feed serializes"));
}
