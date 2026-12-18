//! Start at login, as a per-user LaunchAgent that names this app bundle.
//!
//! A plist file rather than SMAppService: the app is signed ad hoc or with a
//! local identity, and a file can be read, checked and removed by hand. `on`
//! and `off` only write or delete that file; launchd reads it at the next
//! login. Neither starts or stops a running app.

use std::path::{Path, PathBuf};

pub const LABEL: &str = "ai.yonyon.tower.rs";

pub fn agent_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// launchd restarts the app after a crash and leaves it closed after a Quit. On
/// a stop it gives the app three minutes: the app ends between seat renewals.
pub fn agent_plist(binary: &Path) -> String {
    let binary = binary
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{binary}</string><string>ui</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>ExitTimeOut</key><integer>180</integer>
<key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#
    )
}

pub fn run(action: Option<&str>, home: &Path, binary: &Path) -> Result<String, String> {
    let path = agent_path(home);
    match action {
        Some("on") => {
            if !binary.to_string_lossy().contains(".app/Contents/MacOS/") {
                return Err("run this from the installed app: Tower-rs.app/Contents/MacOS/tower-rs login-item on".into());
            }
            let write = || {
                std::fs::create_dir_all(path.parent().unwrap_or(home))?;
                std::fs::write(&path, agent_plist(binary))
            };
            write().map_err(|e| format!("{} did not write: {e}", path.display()))?;
            Ok("start at login: on, from the next login".into())
        }
        Some("off") => match std::fs::remove_file(&path) {
            Ok(()) => Ok("start at login: off".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok("start at login: already off".into())
            }
            Err(e) => Err(format!("{} was not removed: {e}", path.display())),
        },
        Some("status") | None => Ok(format!(
            "start at login: {}",
            if path.is_file() { "on" } else { "off" }
        )),
        Some(other) => Err(format!("unknown action {other:?}; use on, off or status")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_writes_an_agent_for_this_app_and_off_removes_it() {
        let home = std::env::temp_dir().join(format!("tower-login-item-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let app = Path::new("/Users/x/Apps & Tools/Tower-rs.app/Contents/MacOS/tower-rs");
        assert_eq!(run(None, &home, app).unwrap(), "start at login: off");
        run(Some("on"), &home, app).unwrap();
        let text = std::fs::read_to_string(agent_path(&home)).unwrap();
        assert!(text.contains(
            "Apps &amp; Tools/Tower-rs.app/Contents/MacOS/tower-rs</string><string>ui</string>"
        ));
        assert!(text.contains("<key>SuccessfulExit</key><false/>"));
        assert!(text.contains("<key>ExitTimeOut</key><integer>180</integer>"));
        assert_eq!(
            run(Some("status"), &home, app).unwrap(),
            "start at login: on"
        );
        run(Some("off"), &home, app).unwrap();
        assert!(!agent_path(&home).exists());
        assert!(
            run(Some("off"), &home, app).is_ok(),
            "off twice is not an error"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_bare_binary_never_becomes_a_login_item() {
        let home = std::env::temp_dir().join("tower-login-item-none");
        assert!(run(Some("on"), &home, Path::new("/x/target/debug/tower-rs")).is_err());
        assert!(!agent_path(&home).exists());
    }
}
