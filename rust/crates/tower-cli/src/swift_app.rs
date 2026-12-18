//! Does anything on this Mac still run the Swift app?
//!
//! Its menu bar app is not the only thing that renews seats: a `tower mcp` server
//! started before the switch keeps running the old program, whatever the `tower`
//! link points at now. So this asks the system which file each process runs.

use std::io::Error;

const PROC_UID_ONLY: u32 = 4;
const ESRCH: i32 = 3;
const PATH_MAX: usize = 4096;
const SWIFT_PROGRAM: &str = "/Tower.app/Contents/MacOS/Tower";

extern "C" {
    fn geteuid() -> u32;
    fn proc_listpids(kind: u32, info: u32, buffer: *mut i32, bytes: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut u8, bytes: u32) -> i32;
    fn proc_name(pid: i32, buffer: *mut u8, bytes: u32) -> i32;
}

/// How many of this user's processes run the Swift app. Err when the system does
/// not say: that is never "none".
pub fn running() -> Result<usize, String> {
    count(&own_processes()?, program, name)
}

fn count(
    pids: &[i32],
    program: impl Fn(i32) -> Result<Option<String>, String>,
    name: impl Fn(i32) -> Option<String>,
) -> Result<usize, String> {
    let mut swift = 0;
    for &pid in pids {
        match program(pid) {
            Ok(Some(path)) if path.ends_with(SWIFT_PROGRAM) => swift += 1,
            Ok(_) => {}
            // A program deleted or replaced while it runs has no path any more.
            // Its name still says whether it can be the Swift app.
            Err(why) => match name(pid).as_deref() {
                Some("Tower") => swift += 1,
                Some(_) => {}
                None => return Err(format!("cannot tell what process {pid} runs: {why}")),
            },
        }
    }
    Ok(swift)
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

    #[test]
    fn the_swift_app_is_known_by_the_file_it_runs() {
        let program = |pid| match pid {
            1 => Ok(Some("/Users/someone/Applications/Tower.app/Contents/MacOS/Tower".into())),
            2 => Ok(Some("/Users/someone/Applications/Tower-rs.app/Contents/MacOS/tower-rs".into())),
            3 => Ok(None),
            _ => Err("no such file".to_string()),
        };
        let count = |pids: &[i32], name: Option<&str>| count(pids, program, |_| name.map(String::from));
        assert_eq!(count(&[2, 3], None), Ok(0));
        assert_eq!(count(&[1, 2, 3, 1], None), Ok(2));
        // Its app was deleted or replaced while it runs.
        assert_eq!(count(&[4], Some("Tower")), Ok(1));
        assert_eq!(count(&[4], Some("Browser")), Ok(0));
        assert!(count(&[2, 4], None).is_err(), "not knowing is not none");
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
