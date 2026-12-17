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
