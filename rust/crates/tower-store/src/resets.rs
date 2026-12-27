//! One read-only view shared by the panel and tower_resets. All times here are
//! Unix seconds. Clients track which warnings they have already shown.
use super::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use tower_core::resets::{Credit, Kind, Status};
use tower_core::snapshot::apple_to_unix;
use tower_core::{AccountSnapshot, AppleTime, Provider};

#[cfg(test)]
mod tests;

const MANUAL_FILE: &str = "manual-resets.json";
const MANUAL_ERROR: &str =
    "Manual resets cannot be seen. Check the file format and allow only the owner to read it.";

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub rows: Vec<Row>,
    pub warnings: Vec<Warning>,
    pub manual_error: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    nickname: String,
    provider: &'static str,
    source: String,
    manual: bool,
    observed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    age_seconds: Option<i64>,
    /// Count as of the reading. A partial list cannot establish a newer count.
    count: Option<u64>,
    visibility: &'static str,
    details_missing: u64,
    details: Vec<Detail>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    kind: &'static str,
    status: &'static str,
    expires_at: Option<i64>,
    does_not_expire: bool,
    count: u64,
}

impl From<&Credit> for Detail {
    fn from(c: &Credit) -> Self {
        Self {
            kind: match c.reset_type {
                Kind::CodexRateLimits => "codexRateLimits",
                Kind::Unknown => "unknown",
            },
            status: match c.status {
                Status::Available => "available",
                Status::Redeeming => "redeeming",
                Status::Redeemed => "redeemed",
                Status::Unknown => "unknown",
            },
            expires_at: c.expires_at,
            does_not_expire: c.does_not_expire,
            count: 1,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    id: String,
    nickname: String,
    provider: &'static str,
    source: String,
    kind: &'static str,
    expires_at: i64,
    hours: Option<u8>,
    count: u64,
    observed_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    age_seconds: Option<i64>,
    message: &'static str,
    uncertain: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Manual {
    nickname: String,
    source: String,
    kind: String,
    count: u64,
    expires: String,
    entered_at: String,
}

fn instant(s: &str) -> Result<i64, ()> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map(|t| t.unix_timestamp())
        .map_err(|_| ())
}

fn manual_rows(store: &Store, now: i64) -> Result<Vec<Row>, ()> {
    // Check the opened descriptor, so swapping the path cannot replace the
    // file between the privacy check and the read. Never follow a link.
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(store.dir.root.join(MANUAL_FILE))
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(()),
    };
    let meta = file.metadata().map_err(|_| ())?;
    // SAFETY: geteuid takes no pointers and has no preconditions.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(());
    }
    let mut data = Vec::new();
    file.take(65537).read_to_end(&mut data).map_err(|_| ())?;
    if data.len() > 65536 {
        return Err(());
    }
    let entries: Vec<Manual> = serde_json::from_slice(&data).map_err(|_| ())?;
    entries
        .into_iter()
        .map(|e| {
            let entered = instant(&e.entered_at)?;
            let end = instant(&e.expires)?;
            let valid = |s: &str| {
                !s.trim().is_empty()
                    && s.len() <= 96
                    && !s.contains('@')
                    && !s.contains(char::is_control)
            };
            if !valid(&e.nickname)
                || !valid(&e.source)
                || !valid(&e.kind)
                || entered > now
                || end <= entered
            {
                return Err(());
            }
            let kind = match e.kind.as_str() {
                "full" => "full",
                "weekly" => "weekly",
                "session" => "session",
                _ => return Err(()),
            };
            Ok(Row {
                nickname: e.nickname,
                provider: "claude",
                source: e.source,
                manual: true,
                observed_at: Some(entered),
                age_seconds: Some(now - entered),
                count: Some(e.count),
                visibility: "manual",
                details_missing: 0,
                details: vec![Detail {
                    kind,
                    status: if e.count == 0 { "none" } else { "available" },
                    expires_at: Some(end),
                    does_not_expire: false,
                    count: e.count,
                }],
            })
        })
        .collect()
}

impl Store {
    pub fn free_resets(&self, accounts: &[AccountSnapshot], now: AppleTime) -> Report {
        let now = apple_to_unix(now) as i64;
        let mut report = Report::default();
        for a in accounts {
            let codex = match a.kind() {
                Provider::Claude => false,
                Provider::Codex => true,
                _ => continue,
            };
            let observed = a
                .captured_at
                .filter(|t| t.is_finite())
                .map(|t| apple_to_unix(t) as i64)
                .filter(|t| *t <= now);
            let summary = a
                .free_resets
                .as_ref()
                .filter(|_| codex && observed.is_some());
            let count = summary.map(|s| s.available_count);
            let details: Vec<_> = summary
                .into_iter()
                .flat_map(|s| &s.credits)
                .map(Detail::from)
                .collect();
            // Redeemed and in-progress credits can occupy slots in a capped
            // list without explaining any of the available count.
            let listed = details.iter().filter(|d| d.status == "available").count() as u64;
            let row = Row {
                nickname: a.nickname.clone(),
                provider: a.kind().as_str(),
                source: if codex { "Codex usage" } else { "Claude usage" }.to_owned(),
                manual: false,
                observed_at: observed,
                age_seconds: observed.map(|t| now.saturating_sub(t)),
                count,
                visibility: if count.is_some() {
                    "reported"
                } else {
                    "cannot be seen"
                },
                details_missing: count.unwrap_or_default().saturating_sub(listed),
                details,
            };
            report.add(row, now);
        }
        match manual_rows(self, now) {
            Ok(rows) => {
                for row in rows {
                    report.add(row, now);
                }
            }
            Err(()) => report.manual_error = Some(MANUAL_ERROR),
        }
        report.rows.sort_by(|a, b| {
            (a.provider, &a.nickname, a.manual).cmp(&(b.provider, &b.nickname, b.manual))
        });
        report
            .warnings
            .sort_by(|a, b| (a.expires_at, &a.id).cmp(&(b.expires_at, &b.id)));
        report
    }
}

impl Report {
    /// A ticking age would change the JSON on every panel timer tick,
    /// replacing focused controls even when no reading changed.
    pub fn for_panel(mut self) -> Self {
        for row in &mut self.rows {
            row.age_seconds = None;
        }
        for warning in &mut self.warnings {
            warning.age_seconds = None;
        }
        self
    }

    fn add(&mut self, row: Row, now: i64) {
        if let (Some(count), Some(age), Some(at)) = (row.count, row.age_seconds, row.observed_at) {
            let mut ends = BTreeMap::new();
            let mut available: u64 = 0;
            for d in &row.details {
                if d.status != "available" || d.kind == "unknown" || d.count == 0 {
                    continue;
                }
                available = available.saturating_add(d.count);
                if let Some(end) = d.expires_at.filter(|e| *e > at) {
                    *ends.entry((end, d.kind)).or_insert(0u64) += d.count;
                }
            }
            // Contradictory detail cannot identify which credit is still usable.
            if available <= count {
                for ((end, kind), n) in ends {
                    let hours = match end.saturating_sub(now) {
                        -86399..=0 => None,
                        1..=10800 => Some(3),
                        10801..=86400 => Some(24),
                        86401..=172800 => Some(48),
                        _ => continue,
                    };
                    let key = serde_json::to_vec(&(
                        row.provider,
                        &row.nickname,
                        &row.source,
                        kind,
                        end,
                        hours,
                    ))
                    .unwrap();
                    let mut id = String::with_capacity(64);
                    for byte in Sha256::digest(key) {
                        write!(&mut id, "{byte:02x}").unwrap();
                    }
                    if let Some(existing) = self.warnings.iter_mut().find(|w| w.id == id) {
                        existing.count = existing.count.saturating_add(n);
                        existing.age_seconds = existing.age_seconds.max(Some(age));
                        existing.observed_at = existing.observed_at.min(at);
                        existing.uncertain |= age >= tower_core::FRESHNESS_TTL as i64;
                        continue;
                    }
                    self.warnings.push(Warning {
                        id,
                        nickname: row.nickname.clone(),
                        provider: row.provider,
                        source: row.source.clone(),
                        kind,
                        expires_at: end,
                        hours,
                        count: n,
                        observed_at: at,
                        age_seconds: Some(age),
                        message: if hours.is_none() {
                            "ended, last seen unused"
                        } else {
                            "free reset expiring"
                        },
                        uncertain: hours.is_none()
                            || row.manual
                            || age >= tower_core::FRESHNESS_TTL as i64,
                    });
                }
            }
        }
        self.rows.push(row);
    }
}
