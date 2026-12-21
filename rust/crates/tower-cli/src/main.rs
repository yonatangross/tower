//! tower-rs: the Rust port of the tower command line.
//!
//! Implemented: status, mcp, ui, rotate, refresh, retrust, login-item, selftest.
//! Demo mode rules match the Swift binary: TOWER_DEMO=1 plus
//! TOWER_SUPPORT_DIR reads the invented store and nothing else.

mod apps;
mod login_item;
mod rotate;
mod stop;
mod switch;

use std::io::{BufReader, Write};
use std::process::exit;
use tower_core::{advise, partition, snapshot::apple_now, AccountSnapshot, RestRule, SWITCH_THRESHOLD_DEFAULT_PCT};
use tower_store::Store;
use tower_store::SupportDir;

fn rotate_cmd(store: &Store) -> i32 {
    let now = apple_now();
    let outcome = match store.load() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("cannot read the store: {e}");
            return 1;
        }
    };
    let accounts: Vec<AccountSnapshot> = outcome.accounts.into_values().collect();
    let profiles = store.switch_profiles_by_email();
    let report = rotate::rotate_report(&accounts, &profiles, now);
    for line in &report.lines {
        println!("{line}");
    }
    report.code
}

/// Run one of the switch's checks on the real Mac.
fn the_mac<T>(demo: bool, act: impl FnOnce(&switch::Mac) -> Result<T, String>) -> Result<T, String> {
    if demo {
        return Err("demo mode looks at no process, so it cannot know".into());
    }
    let home = std::env::var("HOME").map_err(|_| "could not read HOME")?;
    let home = std::path::Path::new(&home).canonicalize().map_err(|e| format!("could not read the home folder: {e}"))?;
    act(&switch::Mac {
        agent_folders: vec![home.join("Library/LaunchAgents"), "/Library/LaunchAgents".into()],
        home,
        running: &apps::running,
        agent_state: &switch::agent_state,
        server: &switch::server,
    })
}

fn this_app() -> Result<std::path::PathBuf, String> {
    let me = std::env::current_exe().and_then(|p| p.canonicalize());
    me.map_err(|e| format!("could not read where this app is: {e}"))
}

fn switch_verb(words: &[&str], demo: bool) -> Result<String, String> {
    the_mac(demo, |mac| match words {
        ["check"] => switch::check(mac, tower_keychain::seats::bundle_statuses(), || apple_now() + tower_core::APPLE_EPOCH_OFFSET),
        ["back"] => switch::to_swift(mac),
        _ => switch::to_rust(mac, &this_app()?),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut verb = args.first().map(String::as_str).unwrap_or("");
    // Finder and `open` launch the bundle binary with no arguments. Inside a
    // .app that can only mean the menu bar app; outside one (a terminal) the
    // bare invocation keeps falling through to the usage error, because a CLI
    // silently becoming a GUI is its own surprise.
    if verb.is_empty() {
        if let Ok(exe) = std::env::current_exe() {
            if exe.to_string_lossy().contains(".app/Contents/MacOS/") {
                verb = "ui";
            }
        }
    }

    let getenv = |k: &str| std::env::var(k).ok();
    let dir = match SupportDir::resolve(getenv) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            exit(2);
        }
    };

    match verb {
        "status" => {
            let store = Store::live(dir);
            exit(status(&store));
        }
        "mcp" => {
            let store = Store::live(dir);
            stop::when_idle(0);
            let service = tower_mcp::surface::Service {
                store,
                now: apple_now,
            };
            run_mcp(&service);
        }
        "ui" => {
            // The menu bar app: boots AppKit and never returns. Demo mode is
            // allowed so the panel can be compared against the approved
            // mockup with invented data; it reads no keychain either way
            // beyond the account-name lookup the title needs.
            let store = Store::live(dir);
            stop::when_idle(0);
            match tower_ui::run(store) {
                Ok(()) => exit(0),
                Err(e) => {
                    eprintln!("ui: {e}");
                    exit(1);
                }
            }
        }
        "refresh" => {
            let store = Store::live(dir);
            stop::when_idle(1);
            let report = tower_refresh::refresh_active(&store);
            for line in &report.lines {
                println!("{line}");
            }
            // The Cursor cycle rides the same verb: it is silent when
            // unconfigured and loud only on the cursor row itself.
            let cursor = tower_refresh::refresh_cursor(&store);
            for line in &cursor.lines {
                println!("{line}");
            }
            let codex = tower_refresh::refresh_codex(&store);
            for line in &codex.lines {
                println!("{line}");
            }
            let openrouter = tower_refresh::refresh_openrouter(&store);
            for line in &openrouter.lines {
                println!("{line}");
            }
            for line in &tower_refresh::refresh_lanes(&store).lines {
                println!("{line}");
            }
            exit(report.code);
        }
        "retrust" => {
            // The one read that may show the Keychain dialog, started from a
            // terminal or an agent; macOS asks Always Allow once per seat and
            // the user answers it. Demo stores and unsigned builds refuse:
            // neither may show the dialog.
            if dir.demo {
                eprintln!("Re-trust failed: demo mode never reads the real keychain");
                exit(1);
            }
            if !tower_keychain::seats::running_signed() {
                eprintln!("Re-trust failed: keychain access requires a signed build");
                exit(1);
            }
            let store = Store::live(dir);
            match tower_refresh::retrust(&store) {
                Ok(readout) => {
                    println!(
                        "Re-trust: {} remembered seats readable, {} still unreadable, {} copied from the Swift app.",
                        readout.records.len(),
                        readout.unreadable.len(),
                        readout.adopted.len()
                    );
                    if let Some(left) = tower_refresh::retrust_leftover(&readout) {
                        println!("{left}");
                    }
                    exit(0);
                }
                Err(e) => {
                    eprintln!("Re-trust failed: {e}");
                    exit(1);
                }
            }
        }
        "switch" => {
            let words: Vec<&str> = args[1..].iter().map(String::as_str).collect();
            if !matches!(words[..], [] | ["check"] | ["back"]) {
                eprintln!("usage: tower-rs switch check | tower-rs switch | tower-rs switch back");
                exit(2);
            }
            match switch_verb(&words, dir.demo) {
                Ok(said) => println!("{said}"),
                Err(why) => {
                    eprintln!("switch: not done: {why}");
                    exit(1);
                }
            }
        }
        "switch-final" => {
            // The operator's word that the Swift app is not coming back: its
            // copied seats may now be renewed here, which ends them there.
            // Both must never renew the same seat, so nothing may still run it.
            let demo = dir.demo;
            let finished = the_mac(demo, |mac| switch::swift_is_gone(mac, &this_app()?)).and_then(|()| tower_refresh::finish_switch(&Store::live(dir)));
            match finished {
                Ok(0) => println!("switch-final: no seat was held. If the Swift app remembered seats, run tower-rs retrust first and then this again"),
                Ok(n) => println!("switch-final: this app now renews {n} seat(s) copied from the Swift app; the Swift app would need a sign-in for each"),
                Err(why) => {
                    eprintln!("switch-final: not yet, no seat was released: {why}");
                    exit(1);
                }
            }
        }
        "rotate" => {
            let store = Store::live(dir);
            exit(rotate_cmd(&store));
        }
        "login-item" => {
            if dir.demo {
                eprintln!("login-item: demo mode changes nothing on this Mac");
                exit(1);
            }
            // The link in ~/.local/bin may move; the app inside its bundle does not.
            let binary = std::env::current_exe().and_then(|p| p.canonicalize());
            let home = std::env::var("HOME").map(std::path::PathBuf::from);
            let (Ok(binary), Ok(home)) = (binary, home) else {
                eprintln!("login-item: cannot resolve this app or the home directory");
                exit(1);
            };
            match login_item::run(args.get(1).map(String::as_str), &home, &binary) {
                Ok(line) => println!("{line}"),
                Err(e) => {
                    eprintln!("login-item: {e}");
                    exit(1);
                }
            }
        }
        "selftest" => {
            println!("tower-rs selftest: core logic checks run under `cargo test`");
            exit(0);
        }
        other => {
            eprintln!("tower-rs: unknown verb {other:?}; implemented: status, mcp, rotate, refresh, retrust, switch, switch-final, login-item, selftest, ui");
            exit(2);
        }
    }
}

fn floor_burn(store: &Store, accounts: &[AccountSnapshot], now: tower_core::AppleTime) -> Option<tower_core::pace::Burn> {
    let samples = store.pace_samples();
    if samples.is_empty() {
        return None;
    }
    let map: std::collections::HashMap<String, AccountSnapshot> = accounts
        .iter()
        .map(|a| (a.id(), a.clone()))
        .collect();
    let active = store.load_active_seat().map(|s| s.email);
    tower_core::pace::floor_burn(active.as_deref(), &map, &samples, now)
}

fn status(store: &Store) -> i32 {
    let now = apple_now();
    let outcome = match store.load() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("cannot read the store: {e}");
            return 1;
        }
    };
    let accounts: Vec<AccountSnapshot> = outcome.accounts.into_values().collect();
    let active_email = store.load_active_seat().map(|s| s.email);
    let burn = floor_burn(store, &accounts, now);
    let advice = advise(
        active_email.as_deref(),
        &accounts,
        &std::collections::HashSet::new(),
        SWITCH_THRESHOLD_DEFAULT_PCT,
        RestRule::Either,
        now,
        burn.as_ref(),
    );
    let line = match &advice {
        tower_core::Advice::Stay { nick, next, .. } => {
            let next = next.as_deref().map(|n| format!(", next {n}")).unwrap_or_default();
            format!("advice: stay on {nick}{next}")
        }
        tower_core::Advice::SwitchTo { nick, .. } => format!("advice: switch to {nick} with /login"),
        tower_core::Advice::ActiveUnknown { nick, .. } => {
            format!("advice: roomiest is {nick}; active seat unknown")
        }
        tower_core::Advice::ActiveFiveHourUnknown { nick, next, .. } => {
            let next = next.as_deref().map(|n| format!(", next {n}")).unwrap_or_default();
            format!("advice: stay on {nick} (5h not reported){next}")
        }
        tower_core::Advice::AllResting { .. } => "advice: all seats resting".to_string(),
    };
    println!("{line}");
    println!();
    println!("{:<12}{:<12}{:<10}{:<10}state", "seat", "provider", "week left", "5h left");

    let (active, resting) = partition(&accounts, RestRule::Either, now, burn.as_ref());
    for row in &active {
        println!(
            "{:<12}{:<12}{:<10}{:<10}{}",
            row.nickname,
            row.kind().as_str(),
            row.effective_weekly(now)
                .0
                .map(|p| format!("{}%", (100.0 - p).max(0.0).round() as i64))
                .unwrap_or_else(|| "?".to_string()),
            row.effective_five_hour(now)
                .0
                .map(|p| format!("{}%", (100.0 - p).max(0.0).round() as i64))
                .unwrap_or_else(|| "-".to_string()),
            if row.is_recommendable(now) { "ready" } else { "not counted" },
        );
    }
    for (row, why) in &resting {
        println!(
            "{:<12}{:<12}{:<10}{:<10}{}",
            row.nickname,
            row.kind().as_str(),
            "?",
            "-",
            row.resting_state_text(*why, now),
        );
    }
    0
}

fn run_mcp(service: &tower_mcp::surface::Service) -> ! {
    use serde_json::{Map, Value};
    use tower_mcp::protocol::{error_response, result_response, serve, METHOD_NOT_FOUND};

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let reader = BufReader::new(stdin.lock());
    let writer = stdout.lock();

    let result = serve(reader, writer, |message| {
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let is_notification = id.is_none();
        match method {
            "initialize" => {
                let version = message
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("2025-11-25");
                Some(result_response(
                    id.unwrap_or(Value::Null),
                    tower_mcp::surface::initialize_result(version),
                ))
            }
            "notifications/initialized" | "initialized" => None,
            "ping" => Some(result_response(id.unwrap_or(Value::Null), serde_json::json!({}))),
            "tools/list" => Some(result_response(
                id.unwrap_or(Value::Null),
                tower_mcp::surface::tools_list(),
            )),
            "resources/list" => Some(result_response(
                id.unwrap_or(Value::Null),
                serde_json::json!({
                    "resources": [
                        {
                            "uri": "tower://quota-cache",
                            "name": "quota-cache.json",
                            "description": "The mirror file the hooks read, byte-identical to accounts.json",
                            "mimeType": "application/json",
                        }
                    ]
                }),
            )),
            "resources/read" => {
                let uri = message
                    .pointer("/params/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let response_id = id.unwrap_or(Value::Null);
                if uri != "tower://quota-cache" {
                    Some(error_response(
                        response_id,
                        METHOD_NOT_FOUND,
                        &format!("unknown resource {uri}"),
                    ))
                } else {
                    // The mirror is byte-identical to accounts.json; in demo mode the
                    // support directory's own copy stands in for the live mirror path.
                    let path = service.store.dir.accounts_path();
                    match std::fs::read_to_string(&path) {
                        Ok(text) => Some(result_response(
                            response_id,
                            serde_json::json!({
                                "contents": [{
                                    "uri": uri,
                                    "mimeType": "application/json",
                                    "text": text,
                                }]
                            }),
                        )),
                        Err(e) => Some(result_response(
                            response_id,
                            serde_json::json!({
                                "content": [{ "type": "text", "text": format!("mirror unreadable: {e}") }],
                                "isError": true,
                            }),
                        )),
                    }
                }
            }
            "tools/call" => {
                let name = message
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let empty = Map::new();
                let args = message
                    .pointer("/params/arguments")
                    .and_then(Value::as_object)
                    .unwrap_or(&empty);
                let response_id = id.unwrap_or(Value::Null);
                match service.call_tool(name, args) {
                    Ok(result) => Some(result_response(response_id, result)),
                    Err(e) => Some(result_response(
                        response_id,
                        serde_json::json!({
                            "content": [{ "type": "text", "text": e }],
                            "isError": true,
                        }),
                    )),
                }
            }
            _ => {
                if is_notification {
                    None
                } else {
                    Some(error_response(
                        id.unwrap_or(Value::Null),
                        METHOD_NOT_FOUND,
                        &format!("method not found: {method}"),
                    ))
                }
            }
        }
    });
    if let Err(e) = result {
        let _ = writeln!(std::io::stderr(), "mcp transport error: {e}");
        exit(1);
    }
    exit(0);
}
