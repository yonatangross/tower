//! Does anything on this Mac still run the Swift app?
//!
//! Its menu bar app is not the only thing that renews seats: a `tower mcp` server
//! started before the switch keeps running the old program, whatever the `tower`
//! link points at now. The app may also have been renamed, or built from source.
//! So this asks the system which file each process runs and looks inside it.

use std::collections::HashMap;
use std::io::{Error, Read};

const PROC_UID_ONLY: u32 = 4;
const ESRCH: i32 = 3;
const PATH_MAX: usize = 4096;

/// A type name of the Swift app's that its compiled program carries. Written with
/// a gap, so that this program does not carry it: two halves would not do, the
/// linker can put them side by side.
const MARK_WITH_GAP: &str = "ClaudeSeat-Vault";

fn mark() -> Vec<u8> {
    MARK_WITH_GAP.bytes().filter(|b| *b != b'-').collect()
}

/// Sealed by macOS: nobody can have put the Swift app there.
const SYSTEM: [&str; 5] = ["/System/", "/usr/bin/", "/usr/libexec/", "/usr/sbin/", "/bin/"];

extern "C" {
    fn geteuid() -> u32;
    fn proc_listpids(kind: u32, info: u32, buffer: *mut i32, bytes: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut u8, bytes: u32) -> i32;
    fn proc_name(pid: i32, buffer: *mut u8, bytes: u32) -> i32;
}

/// Ok when none of this user's processes runs the Swift app. Err says what does,
/// or what could not be told: that is never "none".
pub fn gone() -> Result<(), String> {
    judge(&own_processes()?, program, name, is_swift_app)
}

fn judge(
    pids: &[i32],
    program: impl Fn(i32) -> Result<Option<String>, String>,
    name: impl Fn(i32) -> Option<String>,
    is_swift: impl Fn(&str) -> Result<bool, String>,
) -> Result<(), String> {
    let mut known: HashMap<String, Result<bool, String>> = HashMap::new();
    let (mut swift, mut unclear) = (0, Vec::new());
    for &pid in pids {
        let verdict = match program(pid) {
            Ok(None) => Ok(false),
            Ok(Some(path)) if SYSTEM.iter().any(|s| path.starts_with(s)) => Ok(false),
            Ok(Some(path)) => known.entry(path).or_insert_with_key(|p| is_swift(p)).clone(),
            // Deleted or replaced while it runs, so its file says nothing.
            Err(why) => Err(why),
        };
        match verdict {
            Ok(true) => swift += 1,
            Ok(false) => {}
            Err(why) => unclear.push(format!("{} (process {pid}): {why}", name(pid).unwrap_or("?".into()))),
        }
    }
    if swift > 0 {
        return Err(format!(
            "{swift} process(es) still run the Swift app: its menu bar app, or a `tower mcp` server started before \
             the switch. Quit the app, restart the shared MCP server and end the sessions that started their own"
        ));
    }
    if unclear.is_empty() {
        return Ok(());
    }
    let more = unclear.len().saturating_sub(5);
    unclear.truncate(5);
    let more = if more > 0 { format!("; and {more} more") } else { String::new() };
    Err(format!("cannot tell what these run, so restart them or end them first: {}{more}", unclear.join("; ")))
}

/// By what the file contains. Its name counts too, for a build so old or so
/// stripped that the mark is missing.
fn is_swift_app(path: &str) -> Result<bool, String> {
    if path.rsplit('/').next().is_some_and(|f| f.eq_ignore_ascii_case("tower")) {
        return Ok(true);
    }
    let file = std::fs::File::open(path).map_err(|e| format!("its program does not read ({e})"))?;
    contains(file, &mark()).map_err(|e| format!("its program does not read ({e})"))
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

    const RUST: &str = "/Users/someone/Applications/Tower-rs.app/Contents/MacOS/tower-rs";

    fn verdict(pids: &[i32]) -> Result<(), String> {
        let program = |pid| match pid {
            1 => Ok(Some("/Users/someone/Applications/Old limits.app/Contents/MacOS/Limits".into())),
            2 => Ok(Some(RUST.into())),
            3 => Ok(None),
            4 => Ok(Some("/usr/bin/ssh-agent".into())),
            5 => Ok(Some("/Users/someone/locked".into())),
            _ => Err("no such file".to_string()),
        };
        let is_swift = |path: &str| match path {
            p if p.ends_with("/Limits") => Ok(true),
            RUST => Ok(false),
            "/Users/someone/locked" => Err("permission denied".to_string()),
            other => panic!("a system program was read: {other}"),
        };
        judge(pids, program, |pid| (pid == 6).then(|| "Browser".to_string()), is_swift)
    }

    #[test]
    fn any_process_that_is_the_swift_app_or_unclear_refuses() {
        assert_eq!(verdict(&[2, 3, 4]), Ok(()));
        assert!(verdict(&[1, 2, 1]).unwrap_err().starts_with("2 process(es) still run the Swift app"));
        let locked = verdict(&[2, 5]).unwrap_err();
        assert!(locked.contains("? (process 5): permission denied"), "{locked}");
        let replaced = verdict(&[2, 6]).unwrap_err();
        assert!(replaced.contains("Browser (process 6): no such file"), "{replaced}");
        assert!(verdict(&[1, 6]).unwrap_err().contains("still run the Swift app"), "the sure one is named first");
    }

    /// Renamed, moved or built from source: the file itself says what it is.
    #[test]
    fn the_swift_app_is_known_by_its_content_not_its_name() {
        let dir = std::env::temp_dir().join(format!("tower-swift-app-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, content: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            path.to_string_lossy().into_owned()
        };
        // Across the edge of a block, where a careless search misses it.
        let mut big = vec![b'C'; (1 << 20) - 5];
        big.extend(mark());
        assert_eq!(is_swift_app(&file("limits", &big)), Ok(true));
        assert_eq!(is_swift_app(&file("other", MARK_WITH_GAP.as_bytes())), Ok(false));
        assert_eq!(is_swift_app(&file("Tower", b"stripped")), Ok(true), "its own name is enough");
        assert!(is_swift_app(&dir.join("gone").to_string_lossy()).is_err());
        // This program knows the mark and must not take itself for the Swift app.
        assert_eq!(is_swift_app(&std::env::current_exe().unwrap().to_string_lossy()), Ok(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_system_answers_for_this_very_process() {
        let me = std::process::id() as i32;
        assert!(own_processes().unwrap().contains(&me));
        let path = program(me).unwrap().unwrap();
        assert_eq!(std::path::Path::new(&path), std::env::current_exe().unwrap().canonicalize().unwrap());
        assert!(name(me).is_some());
    }
}
