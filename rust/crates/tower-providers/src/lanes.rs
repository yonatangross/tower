//! Agent lanes that publish a quota Tower can read without spending one.
//!
//! - Devin: its CLI caches its own GetUserStatus answer on disk. One file read.
//! - Antigravity: `agy -p "/quota"` prints one tab-separated record per quota
//!   window and exits, with no model turn.
//!
//! Both print percent REMAINING; `apply` is the one place it becomes percent
//! used. `captured_at` is when the TOOL took the reading, so an old cache reads
//! as old. A reading with no time, or no valid percentage, is an error and
//! never a row: a row without evidence would pose as free room.

use std::path::{Path, PathBuf};

use base64::Engine;
use tower_core::snapshot::unix_to_apple;
use tower_core::{AccountSnapshot, AppleTime, ScopedLimit};

use crate::claude::parse_iso_date;

const AGY_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, Clone, PartialEq)]
pub struct LaneQuota {
    pub plan: Option<String>,
    pub short_remaining: Option<f64>,
    pub weekly_remaining: Option<f64>,
    pub short_resets_at: Option<AppleTime>,
    pub weekly_resets_at: Option<AppleTime>,
    /// When the tool itself took the reading.
    pub observed_at: AppleTime,
    /// What the short window is called. Devin's is a day, not five hours.
    pub short_label: &'static str,
    /// "cache" (the tool's own file) or "live" (the tool was asked just now).
    pub source: &'static str,
}

/// Fold a lane's quota into its row, as percent USED like every other row.
pub fn apply(quota: &LaneQuota, snap: &mut AccountSnapshot, now: AppleTime) {
    let used = |left: Option<f64>| left.map(|l| (100.0 - l).clamp(0.0, 100.0));
    snap.plan = quota.plan.clone().unwrap_or_else(|| "lane".to_string());
    snap.five_hour_pct = used(quota.short_remaining);
    snap.five_hour_resets_at = quota.short_resets_at;
    snap.weekly_pct = used(quota.weekly_remaining);
    snap.weekly_resets_at = quota.weekly_resets_at;
    snap.scoped = [
        (quota.short_label, snap.five_hour_pct, quota.short_resets_at),
        ("Weekly", snap.weekly_pct, quota.weekly_resets_at),
    ]
    .into_iter()
    .filter(|(_, pct, _)| pct.is_some())
    .map(|(label, percent, resets_at)| ScopedLimit {
        label: label.to_string(),
        percent,
        resets_at,
        reset: None,
    })
    .collect();
    snap.captured_at = Some(quota.observed_at);
    snap.source = Some(quota.source.to_string());
    snap.read_at = Some(now);
    snap.last_error = None;
}

/// A login item has no shell PATH, so the installers' own location is checked.
fn installed(home: &Path, name: &str) -> Option<PathBuf> {
    let path = home.join(".local/bin").join(name);
    path.is_file().then_some(path)
}

// MARK: Devin

pub fn read_devin(home: &Path) -> Result<LaneQuota, String> {
    installed(home, "devin").ok_or("not installed")?;
    let file =
        newest_status(&home.join(".cache/devin/cli")).ok_or("no user status cache on disk")?;
    let data =
        std::fs::read(file).map_err(|e| format!("the user status cache did not read: {e}"))?;
    devin_status(&data).ok_or_else(|| "the user status cache did not decode".to_string())
}

fn newest_status(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("user_status.") && name.ends_with(".bin")
        })
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

/// The cache is JSON: `payload` is base64 protobuf, `fetched_at_secs` is when
/// the CLI last asked. Response field 13 is the plan status; inside it 1 is the
/// plan (2 its name), 14 and 15 the daily and weekly percent remaining, 17 and
/// 18 their reset stamps. A percent above 100 means the schema moved, so it is
/// dropped rather than shown.
pub fn devin_status(data: &[u8]) -> Option<LaneQuota> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        fetched_at_secs: Option<f64>,
        payload: String,
    }
    let env: Envelope = serde_json::from_slice(data).ok()?;
    let payload = base64::engine::general_purpose::STANDARD
        .decode(env.payload)
        .ok()?;
    let observed_at = env
        .fetched_at_secs
        .map(unix_to_apple)
        .filter(|t| t.is_finite() && *t >= 0.0)?;
    let fields = proto_fields(&payload);
    let status = proto_fields(bytes_of(&fields, 13)?);
    let pct = |n| {
        varint_of(&status, n)
            .filter(|v| *v <= 100)
            .map(|v| v as f64)
    };
    let stamp = |n| {
        varint_of(&status, n)
            .filter(|v| *v > 0)
            .map(|v| unix_to_apple(v as f64))
    };
    let (daily, weekly) = (pct(14), pct(15));
    if daily.is_none() && weekly.is_none() {
        return None;
    }
    Some(LaneQuota {
        plan: bytes_of(&status, 1)
            .map(proto_fields)
            .and_then(|plan| bytes_of(&plan, 2).map(|b| String::from_utf8_lossy(b).into_owned())),
        short_remaining: daily,
        weekly_remaining: weekly,
        short_resets_at: stamp(17),
        weekly_resets_at: stamp(18),
        observed_at,
        short_label: "Daily",
        source: "cache",
    })
}

enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

type Fields<'a> = Vec<(u64, Wire<'a>)>;

/// The top-level fields of one protobuf message. A field this cannot step over
/// ends the walk early: something a newer CLI added must not blank the lane.
fn proto_fields(data: &[u8]) -> Fields<'_> {
    fn varint(data: &[u8], at: &mut usize) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *data.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    let mut fields = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let Some(tag) = varint(data, &mut at) else {
            break;
        };
        let width = match tag & 7 {
            0 => {
                let Some(v) = varint(data, &mut at) else {
                    break;
                };
                fields.push((tag >> 3, Wire::Varint(v)));
                continue;
            }
            1 => 8,
            5 => 4,
            2 => match varint(data, &mut at).and_then(|n| usize::try_from(n).ok()) {
                Some(n) => n,
                None => break,
            },
            _ => break,
        };
        let Some(bytes) = at.checked_add(width).and_then(|end| data.get(at..end)) else {
            break;
        };
        fields.push((tag >> 3, Wire::Bytes(bytes)));
        at += width;
    }
    fields
}

fn varint_of(fields: &Fields<'_>, number: u64) -> Option<u64> {
    fields.iter().rev().find_map(|(n, w)| match w {
        Wire::Varint(v) if *n == number => Some(*v),
        _ => None,
    })
}

fn bytes_of<'a>(fields: &Fields<'a>, number: u64) -> Option<&'a [u8]> {
    fields.iter().rev().find_map(|(n, w)| match w {
        Wire::Bytes(b) if *n == number => Some(*b),
        _ => None,
    })
}

// MARK: Antigravity

pub fn read_agy(home: &Path) -> Result<LaneQuota, String> {
    let binary = installed(home, "agy").ok_or("not installed")?;
    let text = run_bounded(&binary, &["-p", "/quota"], AGY_TIMEOUT_SECS)
        .ok_or("`agy -p /quota` did not answer")?;
    agy_quota(&text, tower_core::snapshot::apple_now())
        .ok_or_else(|| "`agy -p /quota` printed no quota row this build can read".to_string())
}

/// One record per window: family, limit name, percent remaining, reset time.
/// The families are separate pools and this build does not know which model
/// the next lane will use, so each window takes its tightest pool: room is
/// never overstated.
pub fn agy_quota(text: &str, now: AppleTime) -> Option<LaneQuota> {
    let mut short: Option<(f64, Option<AppleTime>)> = None;
    let mut weekly: Option<(f64, Option<AppleTime>)> = None;
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
        let [_, label, percent, reset, ..] = fields.as_slice() else {
            continue;
        };
        let label = label.to_lowercase();
        let slot = if label.contains("five hour") {
            &mut short
        } else if label.contains("weekly") {
            &mut weekly
        } else {
            continue;
        };
        let Ok(left) = percent.trim_end_matches('%').parse::<f64>() else {
            continue;
        };
        if !(0.0..=100.0).contains(&left) {
            continue;
        }
        if slot.is_none_or(|(tightest, _)| left < tightest) {
            *slot = Some((left, parse_iso_date(reset)));
        }
    }
    if short.is_none() && weekly.is_none() {
        return None;
    }
    Some(LaneQuota {
        plan: None,
        short_remaining: short.map(|s| s.0),
        weekly_remaining: weekly.map(|w| w.0),
        short_resets_at: short.and_then(|s| s.1),
        weekly_resets_at: weekly.and_then(|w| w.1),
        observed_at: now,
        short_label: "5h",
        source: "live",
    })
}

/// Run a read command and return its stdout, or None on a timeout, a failed
/// start or no output. stdout is drained on its own thread so a full pipe
/// cannot outlast the deadline.
fn run_bounded(binary: &Path, args: &[&str], timeout_secs: u64) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let path = std::env::var("PATH").unwrap_or_default();
    let mut child = Command::new(binary)
        .args(args)
        .env(
            "PATH",
            format!("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:{path}"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let _ = tx.send(text);
    });
    let answer = rx
        .recv_timeout(std::time::Duration::from_secs(timeout_secs))
        .ok();
    if answer.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    answer.filter(|text| !text.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(number: u64, wire: u64, out: &mut Vec<u8>) {
        varint(number << 3 | wire, out);
    }

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        while v >= 0x80 {
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn message(number: u64, body: &[u8], out: &mut Vec<u8>) {
        tag(number, 2, out);
        varint(body.len() as u64, out);
        out.extend_from_slice(body);
    }

    fn devin_cache(daily: u64, fetched: serde_json::Value) -> Vec<u8> {
        let mut plan = Vec::new();
        message(2, b"Max", &mut plan);
        let mut status = Vec::new();
        message(1, &plan, &mut status);
        for (n, v) in [
            (14, daily),
            (15, 29),
            (17, 1_800_000_000),
            (18, 1_800_300_000),
        ] {
            tag(n, 0, &mut status);
            varint(v, &mut status);
        }
        let mut body = Vec::new();
        message(13, &status, &mut body);
        let payload = base64::engine::general_purpose::STANDARD.encode(body);
        serde_json::to_vec(&serde_json::json!({"fetched_at_secs": fetched, "payload": payload}))
            .unwrap()
    }

    fn blank(provider: &str) -> AccountSnapshot {
        serde_json::from_value(serde_json::json!({
            "email": format!("{provider}@local"), "nickname": provider,
            "plan": "lane", "provider": provider
        }))
        .unwrap()
    }

    #[test]
    fn devin_remaining_becomes_used_and_keeps_the_tools_own_time() {
        let quota = devin_status(&devin_cache(100, serde_json::json!(1_799_999_000.0))).unwrap();
        let mut row = blank("devin");
        apply(&quota, &mut row, 900_000_000.0);
        assert_eq!((row.five_hour_pct, row.weekly_pct), (Some(0.0), Some(71.0)));
        assert_eq!(row.captured_at, Some(unix_to_apple(1_799_999_000.0)));
        assert_eq!(
            (row.plan.as_str(), row.source.as_deref()),
            ("Max", Some("cache"))
        );
        assert_eq!(row.scoped[0].label, "Daily");
    }

    #[test]
    fn devin_without_a_time_is_no_reading_and_a_bad_percent_is_dropped() {
        assert!(devin_status(&devin_cache(100, serde_json::Value::Null)).is_none());
        let quota = devin_status(&devin_cache(734, serde_json::json!(1_799_999_000.0))).unwrap();
        assert_eq!(
            (quota.short_remaining, quota.weekly_remaining),
            (None, Some(29.0))
        );
        assert!(devin_status(b"{}").is_none());
    }

    #[test]
    fn agy_takes_the_tightest_pool_per_window() {
        let text = "Gemini Models\tWeekly Limit Remaining\t93%\t2026-11-25T22:58:27Z\n\
                    Gemini Models\tFive Hour Limit Remaining\t99%\t2026-11-20T12:16:15Z\n\
                    Claude and GPT models\tWeekly Limit Remaining\t90%\t2026-11-26T17:12:56Z\n\
                    Claude and GPT models\tFive Hour Limit Remaining\t91%\t2026-11-20T10:50:12Z\n";
        let quota = agy_quota(text, 5.0).unwrap();
        assert_eq!(
            (quota.short_remaining, quota.weekly_remaining),
            (Some(91.0), Some(90.0))
        );
        assert_eq!(
            quota.weekly_resets_at,
            parse_iso_date("2026-11-26T17:12:56Z")
        );
        assert!(agy_quota("please sign in\n", 5.0).is_none());
    }

    #[test]
    fn a_command_that_hangs_is_cut_off() {
        assert!(run_bounded(Path::new("/bin/sleep"), &["5"], 1).is_none());
        assert_eq!(
            run_bounded(Path::new("/bin/echo"), &["ok"], 5).as_deref(),
            Some("ok\n")
        );
    }
}
