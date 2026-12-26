use super::*;
use crate::SupportDir;
use serde_json::json;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use tower_core::resets::Summary;
use tower_core::snapshot::unix_to_apple;

fn folder() -> Store {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "tower-free-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    Store::new(SupportDir { root, demo: true })
}

const END: i64 = 1_800_000_000;
fn codex() -> AccountSnapshot {
    serde_json::from_value(json!({
        "email":"garden@example.test","nickname":"garden","provider":"codex","plan":"demo",
        "capturedAt":unix_to_apple((END-200000) as f64),
        "freeResets":{"availableCount":1,"credits":[
            {"status":"available","resetType":"codexRateLimits","expiresAt":END}
        ]}
    }))
    .unwrap()
}

#[test]
fn free_reset_bands_stale_observations_and_stable_ids() {
    let store = folder();
    let mut seat = codex();
    let read = |seat: &AccountSnapshot, left: i64| {
        store.free_resets(
            std::slice::from_ref(seat),
            unix_to_apple((END - left) as f64),
        )
    };
    assert!(read(&seat, 172801).warnings.is_empty());
    let mut ids = std::collections::HashSet::new();
    for (left, band) in [
        (172800, 48),
        (86401, 48),
        (86400, 24),
        (10801, 24),
        (10800, 3),
        (1, 3),
    ] {
        let report = read(&seat, left);
        assert_eq!(report.warnings.len(), 1);
        let w = &report.warnings[0];
        assert_eq!(w.hours, Some(band));
        assert_eq!(w.age_seconds, Some(200000 - left));
        assert!(w.uncertain);
        ids.insert(w.id.clone());
    }
    assert_eq!(ids.len(), 3);
    for elapsed in [0, 1, 86399] {
        let ended = read(&seat, -elapsed);
        assert_eq!(ended.warnings[0].message, "ended, last seen unused");
        assert!(ended.warnings[0].uncertain);
        assert_eq!(ended.warnings[0].hours, None);
    }
    assert!(read(&seat, -86400).warnings.is_empty());
    seat.captured_at = Some(unix_to_apple((END - 4000) as f64));
    seat.email = "changed@example.test".into();
    assert!(ids.contains(&read(&seat, 3000).warnings[0].id));
    seat.nickname = "another".into();
    assert!(!ids.contains(&read(&seat, 3000).warnings[0].id));
    seat.nickname = "garden".into();
    seat.free_resets.as_mut().unwrap().credits[0].expires_at = Some(END + 15);
    assert!(!ids.contains(&read(&seat, 3000).warnings[0].id));
    fs::remove_dir_all(store.dir.root).unwrap();
}

#[test]
fn free_reset_unknown_and_unusable_are_not_zero_or_alerts() {
    let store = folder();
    let mut a = codex();
    let now = unix_to_apple((END - 60) as f64);
    for (kind, status, end) in [
        ("unknown", "available", Some(END)),
        ("codexRateLimits", "unknown", Some(END)),
        ("codexRateLimits", "redeeming", Some(END)),
        ("codexRateLimits", "redeemed", Some(END)),
        ("codexRateLimits", "available", None),
    ] {
        a.free_resets = Summary::from_wire(&json!({"availableCount":1,"credits":[
            {"status":status,"resetType":kind,"expiresAt":end}
        ]}));
        let report = store.free_resets(std::slice::from_ref(&a), now);
        assert!(report.warnings.is_empty());
        assert_eq!(report.rows[0].details[0].status, status);
        assert_eq!(report.rows[0].details[0].kind, kind);
        assert_eq!(report.rows[0].details[0].expires_at, end);
        assert_eq!(
            report.rows[0].details_missing,
            u64::from(status != "available")
        );
    }
    a.free_resets = None;
    let report = store.free_resets(std::slice::from_ref(&a), now);
    assert_eq!(report.rows[0].visibility, "cannot be seen");
    assert!(report.rows[0].count.is_none());
    assert!(report.manual_error.is_none());
    for n in [0, 2] {
        a.free_resets = Summary::from_wire(&json!({"availableCount":n,"credits":null}));
        let report = store.free_resets(std::slice::from_ref(&a), now);
        assert_eq!(report.rows[0].count, Some(n));
        assert_eq!(report.rows[0].details_missing, n);
        assert!(report.warnings.is_empty());
    }
    fs::remove_dir_all(store.dir.root).unwrap();
}

#[test]
fn free_reset_manual_source_is_private_dated_and_zoned() {
    let store = folder();
    let path = store.dir.root.join(MANUAL_FILE);
    let now = unix_to_apple(instant("2027-02-10T12:00:00Z").unwrap() as f64);
    let mut data = json!([{"nickname":"garden","kind":"full","count":4,"source":"paper",
        "enteredAt":"2027-02-09T12:00:00Z","expires":"2027-02-10T17:00:00+02:00"}]);
    let read = || store.free_resets(&[], now);
    assert!(read().rows.is_empty() && read().manual_error.is_none());
    fs::write(&path, data.to_string()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read().manual_error.is_some() && read().rows.is_empty());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let r = read();
    assert_eq!(r.rows[0].source, "paper");
    assert!(r.rows[0].manual);
    assert_eq!(r.warnings[0].count, 4);
    assert_eq!(r.warnings[0].hours, Some(3));
    assert_eq!(r.warnings[0].age_seconds, Some(86400));
    data[0]["expires"] = json!("2027-02-10T10:00:00-05:00");
    fs::write(&path, data.to_string()).unwrap();
    assert_eq!(read().warnings[0].id, r.warnings[0].id);
    data[0]["count"] = json!(0);
    fs::write(&path, data.to_string()).unwrap();
    assert_eq!(read().rows[0].details[0].status, "none");
    assert!(read().warnings.is_empty());
    data[0]["kind"] = json!("ful");
    fs::write(&path, data.to_string()).unwrap();
    assert!(read().manual_error.is_some() && read().rows.is_empty());
    data[0]["kind"] = json!("full");
    fs::write(&path, data.to_string()).unwrap();
    let saved = store.dir.root.join("saved");
    fs::rename(&path, &saved).unwrap();
    symlink(&saved, &path).unwrap();
    assert!(read().manual_error.is_some() && read().rows.is_empty());
    fs::remove_file(&path).unwrap();
    fs::rename(&saved, &path).unwrap();
    for bad in ["2027-02-10T15:00:00", "bad"] {
        data[0]["expires"] = json!(bad);
        fs::write(&path, data.to_string()).unwrap();
        assert!(read().manual_error.is_some() && read().rows.is_empty());
    }
    fs::write(&path, "bad data").unwrap();
    assert!(read().manual_error.is_some() && read().warnings.is_empty());
    fs::write(&path, format!("[]{}", " ".repeat(65535))).unwrap();
    assert!(read().manual_error.is_some());
    fs::remove_dir_all(store.dir.root).unwrap();
}

#[test]
fn free_reset_permanent_missing_invalid_and_capped_details() {
    let store = folder();
    let mut a = codex();
    let mut credits = vec![json!({"status":"available","resetType":"codexRateLimits"}); 103];
    credits[0]["expiresAt"] = json!(null);
    credits[2]["expiresAt"] = json!("bad");
    credits[100]["expiresAt"] = json!(END);
    a.free_resets = Summary::from_wire(&json!({"availableCount":103,"credits":credits}));
    assert_eq!(a.free_resets.as_ref().unwrap().credits.len(), 100);
    let row = serde_json::to_value(&a).unwrap();
    let saved: AccountSnapshot = serde_json::from_value(row.clone()).unwrap();
    let report = store.free_resets(&[saved], unix_to_apple((END - 120) as f64));
    assert!(report.warnings.is_empty());
    let result = &report.rows[0];
    assert_eq!(result.details_missing, 3);
    assert!(result.details[0].does_not_expire);
    assert!(result.details[1..]
        .iter()
        .all(|d| !d.does_not_expire && d.expires_at.is_none()));
    fs::remove_dir_all(store.dir.root).unwrap();
}

#[test]
fn free_reset_damaged_summary_preserves_account() {
    let mut row = serde_json::to_value(codex()).unwrap();
    for bad in [
        json!("bad"),
        json!({"availableCount":1,"credits":{}}),
        json!({"availableCount":1,"credits":[{"status":"available","resetType":"codexRateLimits","expiresAt":-1}]}),
    ] {
        row["freeResets"] = bad;
        let restored: AccountSnapshot = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(restored.nickname, "garden");
        assert!(restored.free_resets.is_none());
    }
}
