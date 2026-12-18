//! The built `tower-rs` against an invented store: the wiring the unit tests
//! cannot see, such as which store the binary opens and whether the menu bar
//! app takes its instance lock before it starts.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn demo_store(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tower-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/demo-store");
    for entry in std::fs::read_dir(fixture).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        std::fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
    }
    dir
}

fn tower(store: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tower-rs"));
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", store)
        .env("TOWER_DEMO", "1")
        .env("TOWER_SUPPORT_DIR", store);
    cmd
}

/// Wait for a child, killing it at the deadline. None means it had to be killed.
fn finish(mut child: std::process::Child, within: Duration) -> Option<std::process::Output> {
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > within {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(child.wait_with_output().unwrap())
}

#[test]
fn a_store_write_from_the_binary_also_writes_the_mirror() {
    let store = demo_store("mirror");
    let mut child = tower(&store)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tower_alert_ack","arguments":{"account":"work","window":"5h","level":80}}}"#;
    use std::io::Write;
    writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
    let out = finish(child, Duration::from_secs(20)).expect("mcp answers and exits");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("\"key\""),
        "the ack was saved"
    );
    let mirror =
        std::fs::read(store.join("quota-cache.json")).expect("the binary wrote the mirror");
    assert_eq!(mirror, std::fs::read(store.join("accounts.json")).unwrap());
    let _ = std::fs::remove_dir_all(&store);
}

fn refuses_while_held(lock_name: &str) {
    let store = demo_store(lock_name.trim_start_matches('.'));
    let lock = std::fs::File::create(store.join(lock_name)).unwrap();
    lock.lock().unwrap();
    let child = tower(&store)
        .arg("ui")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A second app would boot AppKit and run until it is killed.
    let out = finish(child, Duration::from_secs(10)).expect("a second menu bar app ends at once");
    assert!(
        out.status.success(),
        "being second is a clean end, so launchd leaves it closed"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("already running"));
    drop(lock);
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn the_menu_bar_app_does_not_start_beside_another_rust_one() {
    refuses_while_held(".gui-instance-rs.lock");
}

/// The Swift build installed here takes this flock before it starts (its
/// `SingleInstance.acquire`); the older public Swift build is checked by
/// bundle id in the app instead.
#[test]
fn the_menu_bar_app_does_not_start_beside_the_swift_one() {
    refuses_while_held(".gui-instance.lock");
}

/// A stop signal ends the server cleanly, and does not hang on a seat lock that
/// will not open or that another process holds: what is under way there does not
/// end with this process. The wait for this process's own renewal is tested in
/// tower-refresh, where one can be invented.
#[test]
fn a_stop_signal_is_a_clean_end_whatever_the_seat_lock_is() {
    for broken in [false, true] {
        let store = demo_store(if broken { "stop-broken" } else { "stop-held" });
        let path = store.join(".seat-keychain.lock");
        let _held = if broken {
            std::fs::create_dir(&path).unwrap();
            None
        } else {
            let lock = std::fs::File::create(&path).unwrap();
            lock.lock().unwrap();
            Some(lock)
        };
        let mut child = tower(&store)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // It answers a call, so it is past its start before the signal comes.
        use std::io::{BufRead, Write};
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}"#).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let term = Command::new("/bin/kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(term.success());
        let out = finish(child, Duration::from_secs(5)).expect("it ends");
        assert_eq!(
            out.status.code(),
            Some(0),
            "a clean end, not a death by signal"
        );
        drop(stdin);
        let _ = std::fs::remove_dir_all(&store);
    }
}

/// `switch-final` lets this app renew the seats the Swift app also holds, so it
/// must refuse while a server started before the switch still runs that app.
#[test]
fn switch_final_refuses_while_something_runs_the_swift_app() {
    let store = demo_store("final");
    let live = store.join("Library/Application Support/Tower");
    std::fs::create_dir_all(&live).unwrap();
    let hold = live.join("renewal-held.json");
    std::fs::write(&hold, r#"["seat@example.com"]"#).unwrap();
    // Any program at that path will do: this one waits on its input.
    let swift = store.join("Old limits.app/Contents/MacOS/Tower");
    std::fs::create_dir_all(swift.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_tower-rs"), &swift).unwrap();
    let mut old = Command::new(&swift)
        .arg("mcp")
        .env_clear()
        .env("HOME", &store)
        .env("TOWER_DEMO", "1")
        .env("TOWER_SUPPORT_DIR", &store)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();

    let out = tower(&store)
        .env_remove("TOWER_DEMO")
        .arg("switch-final")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = old.kill();
    let _ = old.wait();
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("not yet, no seat was released"), "{said}");
    assert!(hold.exists(), "the hold was released anyway");
    let _ = std::fs::remove_dir_all(&store);
}

/// Demo mode looks at no process, so it cannot know that it is safe.
#[test]
fn switch_final_refuses_in_demo_mode() {
    let store = demo_store("final-demo");
    let hold = store.join("renewal-held.json");
    std::fs::write(&hold, r#"["seat@example.com"]"#).unwrap();
    let out = tower(&store).arg("switch-final").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("demo mode"));
    assert!(hold.exists(), "the hold was released in demo mode");
    let _ = std::fs::remove_dir_all(&store);
}

/// The real store is never a demo store, whatever the environment says.
#[test]
fn the_live_support_folder_is_refused_as_a_demo() {
    let home = demo_store("live-as-demo");
    let live = home.join("Library/Application Support/Tower");
    std::fs::create_dir_all(&live).unwrap();
    let out = tower(&home)
        .env("TOWER_SUPPORT_DIR", &live)
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a demo store"));
    let _ = std::fs::remove_dir_all(&home);
}

/// `tower-rs refresh` renews seats too, so a stop or a Ctrl-C must end it between
/// renewals, not on the spot. Its seat work waits on a lock this test holds in a
/// scratch home, so it never gets as far as the keychain or the network.
#[test]
fn a_stopped_refresh_ends_by_itself() {
    for signal in ["-TERM", "-INT", "-HUP"] {
        let home = demo_store(&format!("refresh{signal}"));
        let live = home.join("Library/Application Support/Tower");
        std::fs::create_dir_all(&live).unwrap();
        let lock = std::fs::File::create(live.join(".seat-keychain.lock")).unwrap();
        lock.lock().unwrap();
        let mut child = tower(&home)
            .env_remove("TOWER_DEMO")
            .env_remove("TOWER_SUPPORT_DIR")
            .arg("refresh")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let waiting = child.try_wait().unwrap().is_none();
        let _ = Command::new("/bin/kill")
            .args([signal, &child.id().to_string()])
            .status();
        let out = finish(child, Duration::from_secs(5));
        drop(lock);
        assert!(waiting, "it did not wait for the lock");
        // A death by signal has no code; an unfinished refresh is no success.
        let code = out.expect("it ends").status.code();
        assert!(code.is_some_and(|c| c != 0), "{signal}: {code:?}");
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// Nor does it look at what runs before the link is changed, and a word it does not
/// know is never taken for the switch itself.
#[test]
fn switch_refuses_in_demo_mode_and_on_an_unknown_word() {
    let store = demo_store("switch-demo");
    for (args, code, words) in [
        (vec!["switch"], 1, "demo mode"),
        (vec!["switch", "check"], 1, "demo mode"),
        (vec!["switch", "back"], 1, "demo mode"),
        (vec!["switch", "bakc"], 2, "usage"),
        (vec!["switch", "check", "back"], 2, "usage"),
    ] {
        let out = tower(&store).args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(words),
            "{args:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&store);
}
