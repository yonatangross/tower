//! `tower-rs switch`: move this Mac's `tower` link to the Rust app, or back.
//!
//! The person does what carries a risk: quitting an app and turning its start at
//! login off. This only reads, refuses what it cannot read, and then makes one
//! change, the link, which renews nothing and can be undone. The seats stay the
//! Swift app's until `switch-final`.

use crate::apps::{App, Running, RUST, SWIFT};
use crate::login_item;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How far every seat has to be from its due time when `check` says go.
const SPARE_SECS: f64 = 15.0 * 60.0;
const LIMITS: Limits = Limits { answer: Duration::from_secs(20), end: Duration::from_secs(20), grace: Duration::from_secs(3) };
/// Far more than any roster needs. A server that says more is cut off.
const MOST_OUTPUT: u64 = 8 << 20;
const SETTINGS: &str = "System Settings > General > Login Items & Extensions";

/// How long one answer may take, and how long the server may take to end.
#[derive(Clone, Copy)]
struct Limits {
    answer: Duration,
    end: Duration,
    /// For ending after it was told to, or forced to.
    grace: Duration,
}

/// What this reads of the Mac, so that a test can invent it.
pub struct Mac<'a> {
    pub home: PathBuf,
    pub agent_folders: Vec<PathBuf>,
    pub running: &'a dyn Fn(&App) -> Result<Running, String>,
    /// What macOS says about one LaunchAgent file.
    pub agent_state: &'a dyn Fn(&Path) -> AgentState,
    /// How to start one app's program as a `tower mcp` server.
    pub server: &'a dyn Fn(&Path) -> Command,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AgentState {
    On,
    /// It cannot start until the person allows it in System Settings: they turned
    /// it off, or never allowed it.
    NotAllowed,
    /// macOS gave no answer that says either.
    NoAnswer,
}

impl Mac<'_> {
    fn link(&self) -> PathBuf {
        self.home.join(".local/bin/tower")
    }
}

// ---- check -------------------------------------------------------------------

/// Is this a good moment to quit the Swift app? Reads only.
pub fn check(mac: &Mac, bundles: Result<Vec<Option<i32>>, String>, now_unix: impl Fn() -> f64) -> Result<String, String> {
    let program = swift_program(mac)?;
    let answer = ask((mac.server)(&program), LIMITS)?;
    let verdict = tower_refresh::idle::swift_renewal_idle(&answer, SPARE_SECS, now_unix())?;
    Ok(format!(
        "Now is a good moment: {verdict}.\n{}\n\n\
         Not established, because only the Swift app could say:\n\
         \x20 - whether it renews a seat early, after the provider rejected a token, just as you\n\
         \x20   quit it. That seat would need one sign-in.\n\
         \x20 - whether its own login item is on. Logging out and in after the switch is the proof.\n\n\
         Next: quit Tower from its menu, turn it off in {SETTINGS},\n\
         and open Tower-rs. Then: tower-rs switch",
        bundle_line(bundles)
    ))
}

/// What Re-trust will meet, before the person starts. Counts only, never whose.
fn bundle_line(bundles: Result<Vec<Option<i32>>, String>) -> String {
    const ASKS_FIRST: i32 = -25308;
    let found = match bundles {
        Ok(found) => found,
        Err(why) => return format!("Re-trust: could not read how many saved copies of the seats there are ({why})."),
    };
    let refused = found.iter().flatten().filter(|s| **s != ASKS_FIRST).count();
    let asks = found.iter().flatten().count() - refused;
    let all = found.len();
    if all == 0 {
        return "Re-trust: the Swift app has no saved copy of its seats, so there will be nothing to copy.".into();
    }
    if refused > 0 {
        return format!(
            "Re-trust: the Keychain refuses {refused} of the Swift app's {all} saved copies of the seats. While it does, \
             Re-trust copies nothing at all."
        );
    }
    format!(
        "Re-trust: macOS will ask about {asks} of the Swift app's {all} saved copies of the seats. Allow each one: if a \
         single one is refused, Re-trust copies nothing."
    )
}

/// The installed Swift app. Only the two places the way back can find again: the
/// link forgets where it pointed.
fn swift_program(mac: &Mac) -> Result<PathBuf, String> {
    let installed = "Applications/Tower.app/Contents/MacOS/Tower";
    for place in [mac.home.join(installed), Path::new("/").join(installed)] {
        let Ok(program) = place.canonicalize() else { continue };
        if SWIFT.is_marked(&program.to_string_lossy())? {
            runs(&program)?;
            return Ok(program);
        }
    }
    Err("could not find the Swift app as Tower.app in an Applications folder. The way back needs it there".into())
}

/// May this user run the file at all?
fn runs(program: &Path) -> Result<(), String> {
    extern "C" {
        fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
    }
    const X_OK: i32 = 1;
    let path = std::ffi::CString::new(program.as_os_str().as_encoded_bytes()).map_err(|_| "a path does not read")?;
    if unsafe { access(path.as_ptr(), X_OK) } != 0 {
        return Err(format!("{} is not allowed to run ({})", program.display(), std::io::Error::last_os_error()));
    }
    Ok(())
}

const REQUESTS: [&str; 3] = [
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"tower-rs-switch","version":"1"}}}"#,
    r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tower_seats","arguments":{}}}"#,
    r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tower_accounts","arguments":{}}}"#,
];
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const COST: &str = "These questions renew nothing, but if it was renewing a seat by itself in that moment, that seat needs one sign-in";

/// The Swift app's own answers, from a server started for this and nothing else.
/// One question at a time, each within its limit. It must answer each exactly once
/// and end by itself with success.
///
/// It is ended by force only when every question is answered and it still does not
/// end. In the middle of one it is only told that no more will come.
fn ask(mut server: Command, limits: Limits) -> Result<String, String> {
    let mut server = server
        .env_remove("TOWER_DEMO")
        .env_remove("TOWER_SUPPORT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start the Swift app's server: {e}"))?;
    let (Some(mut input), Some(output)) = (server.stdin.take(), server.stdout.take()) else {
        return Err("could not talk to the Swift app's server".into());
    };
    let (say, lines) = sync_channel(256);
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(output.take(MOST_OUTPUT)).lines() {
            if say.send(line).is_err() {
                break;
            }
        }
    });

    let mut answer = String::new();
    for (n, request) in REQUESTS.iter().enumerate() {
        let id = n as u64 + 1;
        let sent = writeln!(input, "{request}").and_then(|_| input.flush());
        let got = sent.map_err(|_| "the Swift app's server ended early".to_string()).and_then(|_| read_until(&lines, id, limits.answer, &mut answer));
        if let Err(why) = got {
            drop(input);
            let ended = wait(&mut server, limits.grace).is_some();
            let left = if ended { "It has ended" } else { "It was left to finish that question and end by itself" };
            return Err(format!("{why}. {left}. {COST}"));
        }
        if id == 1 {
            let _ = writeln!(input, "{INITIALIZED}");
        }
    }
    drop(input);
    let Some(status) = wait(&mut server, limits.end) else {
        let _ = server.kill();
        // Said only once it is seen: the system can hold a process up.
        let ended = wait(&mut server, limits.grace).is_some();
        let now = if ended { "so it was ended".to_string() } else { format!("and could not be ended: process {} still runs", server.id()) };
        return Err(format!("the Swift app's server answered but did not end in time, {now}. {COST}"));
    };
    if !status.success() {
        return Err(format!("the Swift app's server failed ({status}), so its answers do not count"));
    }
    // Whatever it said after the last answer: a second one makes both worthless.
    let until = Instant::now() + limits.grace;
    loop {
        match next(&lines, until) {
            Ok(line) => keep(line, &mut answer)?,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => return Err("could not read the Swift app's answers to their end".into()),
        }
    }
    for id in 1..=REQUESTS.len() as u64 {
        let replies: Vec<_> = answer.lines().filter(|l| id_of(l) == Some(id)).collect();
        if replies.len() != 1 {
            return Err("the Swift app answered one question more than once".into());
        }
        if !is_result(replies[0]) {
            return Err("the Swift app answered one question with an error".into());
        }
    }
    Ok(answer)
}

fn id_of(line: &str) -> Option<u64> {
    serde_json::from_str::<serde_json::Value>(line).ok()?["id"].as_u64()
}

/// A result and no error beside it.
fn is_result(line: &str) -> bool {
    let reply: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
    reply["result"].is_object() && reply["error"].is_null()
}

/// The next line, but never after `until`: a server that does not stop talking
/// would otherwise always have one more.
fn next<T>(lines: &Receiver<T>, until: Instant) -> Result<T, RecvTimeoutError> {
    match until.checked_duration_since(Instant::now()) {
        Some(left) if !left.is_zero() => lines.recv_timeout(left),
        _ => Err(RecvTimeoutError::Timeout),
    }
}

fn keep(line: std::io::Result<String>, answer: &mut String) -> Result<(), String> {
    let line = line.ok().filter(|l| serde_json::from_str::<serde_json::Value>(l).is_ok());
    answer.push_str(&line.ok_or("could not read the Swift app's answer")?);
    answer.push('\n');
    Ok(())
}

fn read_until(lines: &Receiver<std::io::Result<String>>, id: u64, limit: Duration, answer: &mut String) -> Result<(), String> {
    let until = Instant::now() + limit;
    loop {
        match next(lines, until) {
            Ok(line) => keep(line, answer)?,
            Err(RecvTimeoutError::Disconnected) => return Err("the Swift app's server ended early".into()),
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!("the Swift app did not answer within {} seconds", limit.as_secs()))
            }
        }
        if answer.lines().last().and_then(id_of) == Some(id) {
            return Ok(());
        }
    }
}

fn wait(server: &mut std::process::Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let until = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = server.try_wait() {
            return Some(status);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- switch and switch back ----------------------------------------------------

pub fn to_rust(mac: &Mac, me: &Path) -> Result<String, String> {
    let here = me.to_string_lossy().into_owned();
    let installed = [mac.home.join("Applications"), PathBuf::from("/Applications")];
    if !installed.iter().any(|a| me.starts_with(a)) || !here.contains(".app/Contents/MacOS/") {
        return Err(format!("run this from the installed app, not from {here}: the link would point at a build that can move"));
    }
    // Before anything changes: is there a way back?
    let way_back = swift_program(mac)?;
    read_link(&mac.link())?;
    if let Ok(now) = mac.link().canonicalize() {
        if now != way_back && SWIFT.is(&now.to_string_lossy())? {
            return Err(format!(
                "the tower link leads to another copy of the Swift app ({}), which the way back would not find. Use the one in Applications first",
                now.display()
            ));
        }
    }
    let (moved, servers) = turn(mac, &SWIFT, &RUST, me)?;
    Ok(format!(
        "{moved}\n\n\
         Not established: whether the Swift app comes back at login, by its own login item or by hand.\n\
         {servers} `tower mcp` server(s) still run it now.\n\
         First, so that the Rust app comes back by itself: tower-rs login-item on\n\
         Then log out and in once. That ends those servers, and if Tower does not come back, that is the proof.\n\
         After that: tower-rs retrust   and, when you are sure: tower-rs switch-final\n\
         To go back: quit Tower-rs from its menu, then: tower-rs login-item off   and: tower-rs switch back"
    ))
}

/// The way back waits for every Rust process, servers included: a Rust server left
/// running would renew the same seats as the Swift app.
pub fn to_swift(mac: &Mac) -> Result<String, String> {
    let program = swift_program(mac)?;
    let (moved, _) = turn(mac, &RUST, &SWIFT, &program)?;
    Ok(format!(
        "{moved}\n\n\
         Not established: whether Tower starts at login. Put back only an agent file that runs the Swift app itself,\n\
         turn Tower on in {SETTINGS}, and open Tower.app.\n\
         Log out and in once. If Tower comes back, that is the proof.\n\n\
         If you had run switch-final, each remembered seat needs one sign-in. If not, none does."
    ))
}

/// What has to hold before `switch-final` lets this app renew the seats: nothing
/// runs the Swift app, and nothing this can read would start it again.
pub fn swift_is_gone(mac: &Mac, me: &Path) -> Result<(), String> {
    (mac.running)(&SWIFT)?.none(&SWIFT)?;
    no_agent_mentions_tower(mac, Some(me))?;
    let link = mac.link();
    let leads_to = match link.canonicalize() {
        Ok(to) => to,
        // No link at all starts nothing. One that leads nowhere is unclear.
        Err(_) if link.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => return Ok(()),
        Err(e) => return Err(format!("could not read what {} points at: {e}", link.display())),
    };
    if SWIFT.is(&leads_to.to_string_lossy())? {
        return Err(format!("{} still leads to the Swift app, so a new session would start it. Run tower-rs switch first", link.display()));
    }
    Ok(())
}

/// Read everything, then change the link. Returns what to say and how many of the
/// old app's servers still run.
fn turn(mac: &Mac, from: &App, to: &App, target: &Path) -> Result<(String, usize), String> {
    if !to.is_marked(&target.to_string_lossy())? {
        return Err(format!("{} is not {}", target.display(), to.name));
    }
    runs(target)?;
    // The agents first: reading them takes time, and a server can start meanwhile.
    no_agent_mentions_tower(mac, (to.name == RUST.name).then_some(target))?;
    // Then the look at the processes, right before the link moves.
    let running = (mac.running)(from)?;
    running.only_servers(from)?;
    if to.name == SWIFT.name && running.servers > 0 {
        // Logging out does not end them here: the link still starts the Rust app.
        return Err(format!(
            "{} `tower mcp` server(s) still run the Rust app, and each could renew a seat beside the Swift app. \
             Close every Claude Code, Codex and Cursor session that uses Tower, then run this from a plain terminal",
            running.servers
        ));
    }

    let link = mac.link();
    let old = read_link(&link)?;
    let leads_to = link.canonicalize().map_err(|e| format!("could not read what {} points at: {e}", link.display()))?;
    let leads_to = leads_to.to_string_lossy();
    if !SWIFT.is(&leads_to)? && !RUST.is(&leads_to)? {
        return Err(format!("{} points at neither Tower, so it was left alone", link.display()));
    }
    if old == target {
        return Ok((format!("{} already points at {}. Nothing was changed.", link.display(), to.name), running.servers));
    }
    relink(&link, &old, target, &|_| Ok(()))?;
    if to.name == SWIFT.name {
        if let Some(why) = late_servers(mac) {
            // Back to how it was: the Rust app's servers and the Rust app's link.
            return Err(match relink(&link, target, &old, &|_| Ok(())) {
                Ok(()) => format!("{why}, so the link was put back to the Rust app. Close that session, then run this again"),
                Err(undo) => format!("{why}, and the link could not be put back ({undo}). Run tower-rs switch now"),
            });
        }
    }
    Ok((format!("{} now points at {}.", link.display(), to.name), running.servers))
}

/// A server can still start between the last look and the move. One more look after
/// it finds one, or cannot tell, and the caller undoes the move.
fn late_servers(mac: &Mac) -> Option<String> {
    match (mac.running)(&RUST) {
        Ok(r) if r.servers == 0 && r.others == 0 && r.unclear.is_empty() => None,
        Ok(r) if r.servers > 0 => {
            let pids = r.server_pids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ");
            Some(format!("a `tower mcp` server of the Rust app started while the link moved (process {pids})"))
        }
        // Its menu bar app or a command such as a refresh: either can renew a seat.
        Ok(r) if r.others > 0 => Some(format!("{} other process(es) of the Rust app started while the link moved", r.others)),
        Ok(r) => Some(format!("the look for Rust servers after the move did not read ({})", r.unclear.join("; "))),
        Err(why) => Some(format!("the look for Rust servers after the move did not read ({why})")),
    }
}

fn read_link(link: &Path) -> Result<PathBuf, String> {
    let kind = link.symlink_metadata().map_err(|e| format!("could not read {}: {e}", link.display()))?;
    if !kind.file_type().is_symlink() {
        return Err(format!("{} is not a link, so it was left alone", link.display()));
    }
    link.read_link().map_err(|e| format!("could not read where {} points: {e}", link.display()))
}

/// The one change: a new link beside the old one, renamed over it. `tower` is the
/// old link or the new one at every moment, never missing. `at` lets a test stop
/// here as a crash would.
fn relink(link: &Path, old: &Path, target: &Path, at: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
    let next = link.with_file_name(".tower.next");
    match next.symlink_metadata() {
        // Left by a run that was stopped.
        Ok(kind) if kind.file_type().is_symlink() => {
            std::fs::remove_file(&next).map_err(|e| format!("could not clear {}: {e}", next.display()))?
        }
        Ok(_) => return Err(format!("{} is in the way and is not a link; move it first", next.display())),
        Err(_) => {}
    }
    std::os::unix::fs::symlink(target, &next).map_err(|e| format!("could not make a link beside {}: {e}", link.display()))?;
    at("before the rename")?;
    let undone = |why: String| {
        let _ = std::fs::remove_file(&next);
        Err(why)
    };
    match read_link(link) {
        Ok(now) if now == old => {}
        Ok(_) => return undone(format!("{} changed in the meantime, so it was left alone", link.display())),
        Err(why) => return undone(why),
    }
    if let Err(e) = std::fs::rename(&next, link) {
        return undone(format!("could not put the new link in place: {e}. The old one is still there"));
    }
    at("after the rename")?;
    if read_link(link)? != target {
        return Err(format!("{} does not point where it was put", link.display()));
    }
    Ok(())
}

/// No LaunchAgent may bring Tower up behind the person's back. This does not try to
/// understand what an agent does: one that mentions Tower anywhere, or whose program is
/// a Tower by its content, refuses until it is off. `ours` is the installed Rust app
/// whose own agent is let through, and only letter for letter as it writes it.
fn no_agent_mentions_tower(mac: &Mac, ours: Option<&Path>) -> Result<(), String> {
    for folder in &mac.agent_folders {
        let unread = |e: std::io::Error| format!("could not read the folder {}: {e}", folder.display());
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(unread(e)),
        };
        for entry in entries {
            let file = entry.map_err(unread)?.path();
            if file.extension().is_none_or(|x| x != "plist") {
                continue;
            }
            let unread = |why: String| format!("could not read {}: {why}", file.display());
            let raw = std::fs::read(&file).map_err(|e| unread(e.to_string()))?;
            let known = |app: &Path| file == login_item::agent_path(&mac.home) && raw == login_item::agent_plist(app).as_bytes();
            let job = plist::Value::from_reader(std::io::Cursor::new(&raw)).map_err(|_| unread("it is no job description".into()))?;
            if ours.is_some_and(known) || !mentions_tower(&job).map_err(unread)? {
                continue;
            }
            let says = match (mac.agent_state)(&file) {
                AgentState::NotAllowed => continue,
                AgentState::On => "macOS says it is on",
                AgentState::NoAnswer => "macOS does not say whether it is off",
            };
            return Err(format!(
                "{} mentions Tower, and {says}. Turn it off in {SETTINGS}, or move that file out of its folder \
                 and keep it: put it back after the switch only if it starts the {} app",
                file.display(),
                if ours.is_some() { "Rust" } else { "Swift" }
            ));
        }
    }
    Ok(())
}

fn mentions_tower(value: &plist::Value) -> Result<bool, String> {
    let text = |t: &str| -> Result<bool, String> {
        // The Swift app's first name lives on in its bundle id, with no "tower" in it.
        let low = t.to_lowercase();
        if low.contains("tower") || low.contains("claude-limits") {
            return Ok(true);
        }
        // A renamed app has no such name, but it is still the file.
        match Path::new(t).canonicalize() {
            Ok(file) if t.starts_with('/') && file.is_file() => {
                let file = file.to_string_lossy();
                Ok(SWIFT.is(&file)? || RUST.is(&file)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(format!("{t} does not read ({e})")),
            _ => Ok(false),
        }
    };
    match value {
        plist::Value::String(t) => text(t),
        plist::Value::Array(list) => any(list.iter().map(mentions_tower)),
        plist::Value::Dictionary(d) => any(d.iter().map(|(key, v)| Ok(text(key)? || mentions_tower(v)?))),
        _ => Ok(false),
    }
}

fn any(found: impl Iterator<Item = Result<bool, String>>) -> Result<bool, String> {
    for one in found {
        if one? {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---- the real Mac ----------------------------------------------------------------

pub fn server(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.arg("mcp");
    command
}

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}

/// Measured 2026-12-18: macOS also says "not found" for agents that are installed
/// and running, when it does not answer this process. So that word, and "not
/// registered", are no answer. Only a plain on or off is.
pub fn agent_state(file: &Path) -> AgentState {
    use objc2::{msg_send, runtime::AnyClass};
    let Some(service) = AnyClass::get(c"SMAppService") else { return AgentState::NoAnswer };
    let path = objc2_foundation::NSString::from_str(&file.to_string_lossy());
    let url = objc2_foundation::NSURL::fileURLWithPath(&path);
    let status: isize = unsafe { msg_send![service, statusForLegacyURL: &*url] };
    state_of(status)
}

fn state_of(status: isize) -> AgentState {
    match status {
        1 => AgentState::On,
        2 => AgentState::NotAllowed,
        _ => AgentState::NoAnswer,
    }
}

#[cfg(test)]
mod tests;
