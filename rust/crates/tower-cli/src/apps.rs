//! Which Tower does this process, or this file, belong to?
//!
//! A menu bar app is not the only thing that renews seats: a `tower mcp` server
//! keeps running the program it was started from, whatever the `tower` link points
//! at now. An app may also have been renamed, or built from source. So this asks
//! the system which file each process runs and looks inside it.

use std::collections::HashMap;
use std::io::{Error, Read};

const PROC_UID_ONLY: u32 = 4;
const ESRCH: i32 = 3;
const PATH_MAX: usize = 4096;

/// Sealed by macOS: nobody can have put a Tower there.
const SYSTEM: [&str; 5] = ["/System/", "/usr/bin/", "/usr/libexec/", "/usr/sbin/", "/bin/"];

pub struct App {
    pub name: &'static str,
    pub bundle: &'static str,
    pub file: &'static str,
    /// Its bundle ids, for what starts it by one.
    pub ids: &'static [&'static str],
    /// Text only this app's compiled program carries. A `-` in it is left out, so
    /// that this program does not carry the Swift app's: two halves would not do,
    /// the linker can put them side by side.
    mark: &'static str,
}

/// Its mark is one of its type names.
pub const SWIFT: App = App { name: "the Swift app", bundle: "Tower.app", file: "tower", ids: &tower_ui::app::SWIFT_BUNDLE_IDS, mark: "ClaudeSeat-Vault" };
pub const RUST: App = App { name: "the Rust app", bundle: "Tower-rs.app", file: "tower-rs", ids: &["ai.yonyon.tower.rs"], mark: "this program is the Rust Tower" };

impl App {
    pub fn mark(&self) -> Vec<u8> {
        self.mark.bytes().filter(|b| *b != b'-').collect()
    }

    /// Is this file the app? By what it contains. Its name counts too, for a build
    /// so old or so stripped that the mark is missing.
    pub fn is(&self, path: &str) -> Result<bool, String> {
        if SYSTEM.iter().any(|s| path.starts_with(s)) {
            return Ok(false);
        }
        if path.rsplit('/').next().is_some_and(|f| f.eq_ignore_ascii_case(self.file)) {
            return Ok(true);
        }
        self.is_marked(path)
    }

    /// The same by content alone: for a file that is about to be run or linked.
    pub fn is_marked(&self, path: &str) -> Result<bool, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("its program does not read ({e})"))?;
        contains(file, &self.mark()).map_err(|e| format!("its program does not read ({e})"))
    }
}

extern "C" {
    fn geteuid() -> u32;
    fn proc_listpids(kind: u32, info: u32, buffer: *mut i32, bytes: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut u8, bytes: u32) -> i32;
    fn proc_name(pid: i32, buffer: *mut u8, bytes: u32) -> i32;
    fn sysctl(name: *const i32, len: u32, old: *mut u8, old_len: *mut usize, new: *const u8, new_len: usize) -> i32;
}

/// What of one app runs for this user, this process aside.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Running {
    /// `tower mcp` servers.
    pub servers: usize,
    /// Everything else: the menu bar app, or a command under way.
    pub others: usize,
    /// Processes that could not be told, and why. Never "none".
    pub unclear: Vec<String>,
}

impl Running {
    /// Nothing of it runs, servers included.
    pub fn none(&self, app: &App) -> Result<(), String> {
        let all = self.servers + self.others;
        if all > 0 {
            return Err(format!(
                "{all} process(es) still run {}: its menu bar app, or a `tower mcp` server started before the switch. \
                 Quit the app, then log out and in once: that ends the servers",
                app.name
            ));
        }
        self.clear()
    }

    /// Nothing but servers.
    pub fn only_servers(&self, app: &App) -> Result<(), String> {
        if self.others > 0 {
            return Err(format!("{} still runs. Quit it from its menu first", app.name));
        }
        self.clear()
    }

    fn clear(&self) -> Result<(), String> {
        if self.unclear.is_empty() {
            return Ok(());
        }
        let more = self.unclear.len().saturating_sub(5);
        let more = if more > 0 { format!("; and {more} more") } else { String::new() };
        let first = self.unclear.iter().take(5).cloned().collect::<Vec<_>>().join("; ");
        Err(format!("could not read what these processes run, so restart them or end them first: {first}{more}"))
    }
}

pub fn running(app: &App) -> Result<Running, String> {
    let me = std::process::id() as i32;
    let pids: Vec<i32> = own_processes()?.into_iter().filter(|p| *p != me).collect();
    Ok(judge(&pids, program, arguments, name, |path| app.is(path)))
}

fn judge(
    pids: &[i32],
    program: impl Fn(i32) -> Result<Option<String>, String>,
    arguments: impl Fn(i32) -> Result<Option<Vec<String>>, String>,
    name: impl Fn(i32) -> Option<String>,
    is_app: impl Fn(&str) -> Result<bool, String>,
) -> Running {
    let mut known: HashMap<String, Result<bool, String>> = HashMap::new();
    let mut found = Running::default();
    for &pid in pids {
        let verdict = match program(pid) {
            Ok(None) => Ok(false),
            Ok(Some(path)) => known.entry(path).or_insert_with_key(|p| is_app(p)).clone(),
            // Deleted or replaced while it runs, so its file says nothing.
            Err(why) => Err(why),
        };
        let verdict = match verdict {
            Ok(true) => arguments(pid),
            Ok(false) => Ok(None),
            Err(why) => Err(why),
        };
        match verdict {
            Ok(None) => {}
            Ok(Some(args)) if args.get(1).is_some_and(|a| a == "mcp") => found.servers += 1,
            Ok(Some(_)) => found.others += 1,
            Err(why) => found.unclear.push(format!("{} (process {pid}): {why}", name(pid).unwrap_or("?".into()))),
        }
    }
    found
}

/// The command line of a process. Ok(None): it has ended. The system's answer also
/// holds the environment, which may carry secrets: it is cut off here, unread.
fn arguments(pid: i32) -> Result<Option<Vec<String>>, String> {
    const CTL_KERN: i32 = 1;
    const KERN_PROCARGS2: i32 = 49;
    let mut raw = vec![0u8; 1 << 20];
    let mut len = raw.len();
    let name = [CTL_KERN, KERN_PROCARGS2, pid];
    if unsafe { sysctl(name.as_ptr(), 3, raw.as_mut_ptr(), &mut len, std::ptr::null(), 0) } != 0 {
        let why = Error::last_os_error();
        // The system says EINVAL here for a process that is gone as well.
        return if matches!(program(pid), Ok(None)) { Ok(None) } else { Err(format!("its command line does not read ({why})")) };
    }
    parse_arguments(&raw[..len]).map(Some).ok_or("its command line does not read".into())
}

/// The layout: the argument count, the program's path, zeros, then each argument
/// ended by a zero.
fn parse_arguments(raw: &[u8]) -> Option<Vec<String>> {
    let count = usize::try_from(i32::from_ne_bytes(raw.get(..4)?.try_into().ok()?)).ok()?;
    let rest = &raw[4..];
    let path = rest.iter().position(|b| *b == 0)?;
    let first = path + rest[path..].iter().position(|b| *b != 0)?;
    let args: Vec<String> =
        rest[first..].split(|b| *b == 0).take(count).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    (count > 0 && args.len() == count).then_some(args)
}

fn contains(mut from: impl Read, mark: &[u8]) -> std::io::Result<bool> {
    const BLOCK: usize = 1 << 20;
    let mut buffer = vec![0u8; BLOCK + mark.len()];
    // The end of one block stays in front of the next: the mark may span both.
    let mut kept = 0;
    loop {
        let read = match from.read(&mut buffer[kept..kept + BLOCK]) {
            Ok(0) => return Ok(false),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let filled = kept + read;
        let mut rest = &buffer[..filled];
        while let Some(at) = rest.iter().position(|b| *b == mark[0]) {
            if rest[at..].starts_with(mark) {
                return Ok(true);
            }
            rest = &rest[at + 1..];
        }
        kept = filled.min(mark.len() - 1);
        buffer.copy_within(filled - kept..filled, 0);
    }
}

fn own_processes() -> Result<Vec<i32>, String> {
    let mut pids = vec![0i32; 16_384];
    let bytes = (pids.len() * size_of::<i32>()) as i32;
    let used = unsafe { proc_listpids(PROC_UID_ONLY, geteuid(), pids.as_mut_ptr(), bytes) };
    if used <= 0 || used >= bytes {
        return Err(format!("cannot list the processes: {}", Error::last_os_error()));
    }
    pids.truncate(used as usize / size_of::<i32>());
    pids.retain(|p| *p > 0);
    Ok(pids)
}

/// Ok(None): the process has ended since it was listed.
fn program(pid: i32) -> Result<Option<String>, String> {
    let mut path = vec![0u8; PATH_MAX];
    let used = unsafe { proc_pidpath(pid, path.as_mut_ptr(), PATH_MAX as u32) };
    if used > 0 {
        path.truncate(used as usize);
        return Ok(Some(String::from_utf8_lossy(&path).into_owned()));
    }
    let why = Error::last_os_error();
    if why.raw_os_error() == Some(ESRCH) {
        return Ok(None);
    }
    Err(why.to_string())
}

fn name(pid: i32) -> Option<String> {
    let mut name = vec![0u8; 256];
    let used = unsafe { proc_name(pid, name.as_mut_ptr(), 256) };
    name.truncate(usize::try_from(used).ok().filter(|n| *n > 0)?);
    Some(String::from_utf8_lossy(&name).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "/Users/someone/Applications/Old limits.app/Contents/MacOS/Limits";

    fn survey(pids: &[i32]) -> Running {
        let program = |pid| match pid {
            1 | 2 | 7 => Ok(Some(OLD.to_string())),
            3 => Ok(None),
            4 => Ok(Some("/Users/someone/other".into())),
            5 => Ok(Some("/Users/someone/locked".into())),
            _ => Err("no such file".to_string()),
        };
        let arguments = |pid| match pid {
            1 => Ok(Some(vec!["Limits".to_string()])),
            2 => Ok(Some(vec!["tower".to_string(), "mcp".to_string()])),
            7 => Err("its command line does not read".to_string()),
            _ => panic!("asked for another program's command line"),
        };
        let is_app = |path: &str| match path {
            OLD => Ok(true),
            "/Users/someone/locked" => Err("permission denied".to_string()),
            _ => Ok(false),
        };
        judge(pids, program, arguments, |pid| (pid == 6).then(|| "Browser".to_string()), is_app)
    }

    #[test]
    fn whatever_runs_the_app_or_is_unclear_refuses() {
        let other = survey(&[3, 4]);
        assert!(other.none(&SWIFT).is_ok() && other.only_servers(&SWIFT).is_ok());
        let server = survey(&[2, 4, 2]);
        assert!(server.only_servers(&SWIFT).is_ok());
        assert!(server.none(&SWIFT).unwrap_err().starts_with("2 process(es) still run the Swift app"));
        let app = survey(&[1, 2]);
        assert!(app.only_servers(&SWIFT).unwrap_err().starts_with("the Swift app still runs"));
        for (pid, words) in [
            (5, "? (process 5): permission denied"),
            (6, "Browser (process 6): no such file"),
            (7, "? (process 7): its command line does not read"),
        ] {
            let unclear = survey(&[4, pid]);
            for said in [unclear.none(&SWIFT).unwrap_err(), unclear.only_servers(&SWIFT).unwrap_err()] {
                assert!(said.contains(words), "{said}");
            }
        }
    }

    /// Renamed, moved or built from source: the file itself says what it is.
    #[test]
    fn an_app_is_known_by_its_content_not_its_name() {
        let dir = std::env::temp_dir().join(format!("tower-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, content: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            path.to_string_lossy().into_owned()
        };
        // Across the edge of a block, where a careless search misses it.
        let mut big = vec![b'C'; (1 << 20) - 5];
        big.extend(SWIFT.mark());
        assert_eq!(SWIFT.is(&file("limits", &big)), Ok(true));
        assert_eq!(SWIFT.is(&file("other", SWIFT.mark.as_bytes())), Ok(false));
        let stripped = file("Tower", b"stripped");
        assert_eq!(SWIFT.is(&stripped), Ok(true), "its own name is enough to refuse");
        assert_eq!(SWIFT.is_marked(&stripped), Ok(false), "but not to run it");
        assert!(SWIFT.is(&dir.join("gone").to_string_lossy()).is_err());
        // This program knows both marks, and is only the Rust app.
        let me = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        assert_eq!((SWIFT.is(&me), RUST.is(&me)), (Ok(false), Ok(true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_line_is_read_without_the_environment() {
        let mut raw = 2i32.to_ne_bytes().to_vec();
        raw.extend(b"/a b/tower\0\0\0\0tower\0mcp\0SECRET=x\0");
        assert_eq!(parse_arguments(&raw), Some(vec!["tower".to_string(), "mcp".to_string()]));
        assert_eq!(parse_arguments(&raw[..3]), None);
        assert_eq!(parse_arguments(&raw[..8]), None);
    }

    #[test]
    fn the_system_answers_for_this_very_process() {
        let me = std::process::id() as i32;
        assert!(own_processes().unwrap().contains(&me));
        let path = program(me).unwrap().unwrap();
        assert_eq!(std::path::Path::new(&path), std::env::current_exe().unwrap().canonicalize().unwrap());
        assert!(name(me).is_some());
        assert_eq!(arguments(me).unwrap().unwrap(), std::env::args().collect::<Vec<_>>());
    }
}
