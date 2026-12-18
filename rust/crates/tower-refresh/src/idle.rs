//! Is the Swift app between seat renewals?
//!
//! It asks the provider for a new token first and takes the seat lock only to
//! save it, so nothing outside can see a renewal that is under way. What can be
//! read is `tower_seats`: when each seat falls due. The app renews a seat in two
//! cases, when it is due, or when the provider refuses a token early. A seat
//! being renewed because it is due still reads as due until it is saved, so
//! "no seat is due for a while" rules the first case out. The second leaves no
//! trace: an accepted answer here lowers the risk, it does not end it.
//!
//! Anything missing, old or unreadable is a refusal.

use serde_json::Value;
use tower_core::snapshot::apple_to_unix;
use tower_providers::claude::parse_iso_date;

/// An answer older than this says nothing about now.
const ANSWER_TTL_SECS: f64 = 60.0;
/// The app polls every five minutes; give a due seat two polls to renew.
const AFTER_DUE_SECS: f64 = 600.0;

/// Ok with a line to print when no seat falls due within `spare_secs`; Err with
/// why not and when to try again. `answer` is the output of `tower mcp` for one
/// `tower_seats` call with id 2. No seat is named: the text may be shared.
pub fn swift_renewal_idle(answer: &str, spare_secs: f64, now_unix: f64) -> Result<String, String> {
    let again = "try again in a few minutes";
    let reply = answer
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["id"] == 2)
        .ok_or(format!("the Swift app did not answer tower_seats; {again}"))?;
    let result = &reply["result"];
    if result["isError"] == true {
        return Err(format!("the Swift app could not read its seats; {again}"));
    }
    let seats = &result["structuredContent"];
    let date = |v: &Value| v.as_str().and_then(parse_iso_date).map(apple_to_unix);

    let at = date(&seats["generatedAt"]).ok_or(format!(
        "the Swift app's seat list has no time on it; {again}"
    ))?;
    if (now_unix - at).abs() > ANSWER_TTL_SECS {
        return Err(format!(
            "the Swift app's seat list is not from now; {again}"
        ));
    }
    let retention = seats["retentionEnabled"]
        .as_bool()
        .ok_or("the Swift app did not say whether it remembers seats")?;
    let retained = seats["retained"]
        .as_array()
        .ok_or("the Swift app gave no list of remembered seats")?;
    let unreadable = seats["unreadable"]
        .as_array()
        .ok_or("the Swift app did not say which seats it cannot read")?;
    if !unreadable.is_empty() {
        return Err(format!(
            "the Swift app cannot read {} of its seats, so their due times are unknown; press Re-trust in its panel first",
            unreadable.len()
        ));
    }
    if retained.is_empty() {
        return if retention {
            Err(
                "the Swift app remembers seats but lists none; press Re-trust in its panel first"
                    .into(),
            )
        } else {
            Ok("the Swift app remembers no seats, so it renews none".into())
        };
    }

    let mut blocked_until: Option<f64> = None;
    let mut blocking = 0;
    for seat in retained {
        // Without a refresh token there is nothing to renew.
        match seat["hasRefreshToken"].as_bool() {
            Some(false) => continue,
            Some(true) => {}
            None => return Err("the Swift app did not say whether a seat can be renewed".into()),
        }
        let due =
            date(&seat["dueAt"]).ok_or("a seat has no due time, so it may be renewing now")?;
        // Its own verdict counts as well as the clock, in case they disagree.
        if due < now_unix + spare_secs || seat["decision"] == "due" {
            blocking += 1;
            let free = due.max(now_unix) + AFTER_DUE_SECS;
            blocked_until = Some(blocked_until.map_or(free, |t: f64| t.max(free)));
        }
    }
    match blocked_until {
        None => Ok(format!(
            "no seat is due for renewal in the next {} minutes ({} remembered)",
            (spare_secs / 60.0).round() as i64,
            retained.len()
        )),
        Some(free) => Err(format!(
            "{blocking} of {} remembered seats are due for renewal now or soon; try again in about {} minutes. \
             If it still says so then, that seat needs a sign-in in the Swift app first",
            retained.len(),
            ((free - now_unix) / 60.0).ceil() as i64
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tower_core::snapshot::{iso_utc, unix_to_apple};

    const NOW: f64 = 1_800_000_000.0;
    const SPARE: f64 = 600.0;

    fn at(secs: f64) -> String {
        iso_utc(unix_to_apple(NOW + secs))
    }

    fn seat(due_in: f64) -> Value {
        json!({"email": "seat@example.com", "hasRefreshToken": true, "decision": "fresh", "dueAt": at(due_in)})
    }

    fn check(edit: impl FnOnce(&mut Value)) -> Result<String, String> {
        let mut seats = json!({
            "generatedAt": at(-2.0), "retentionEnabled": true,
            "retained": [seat(7_000.0), seat(SPARE + 1.0)], "unreadable": [],
        });
        edit(&mut seats);
        let lines = format!(
            "{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "result": {}}),
            json!({"jsonrpc": "2.0", "id": 2, "result": {"structuredContent": seats}})
        );
        swift_renewal_idle(&lines, SPARE, NOW)
    }

    #[test]
    fn every_seat_well_before_its_due_time_is_accepted() {
        let said = check(|_| {}).unwrap();
        assert!(said.contains("next 10 minutes (2 remembered)"), "{said}");
        // A seat that cannot renew is at no risk, however old it is.
        check(|s| {
            s["retained"][0] =
                json!({"hasRefreshToken": false, "decision": "noRefreshToken", "dueAt": null})
        })
        .unwrap();
        check(|s| {
            s["retentionEnabled"] = json!(false);
            s["retained"] = json!([]);
        })
        .unwrap();
    }

    #[test]
    fn a_seat_due_now_or_soon_refuses_and_says_when_to_try_again() {
        let soon = check(|s| s["retained"][0] = seat(SPARE - 1.0)).unwrap_err();
        assert!(
            soon.contains("1 of 2") && soon.contains("about 20 minutes"),
            "{soon}"
        );
        let overdue = check(|s| s["retained"][0] = seat(-400.0)).unwrap_err();
        assert!(overdue.contains("about 10 minutes"), "{overdue}");
        assert!(!overdue.contains("@"), "no seat is named");
        // The seat the CLI holds counts like any other.
        check(|s| {
            s["retained"][0] = seat(-400.0);
            s["retained"][0]["decision"] = json!("activeSeat");
        })
        .unwrap_err();
        check(|s| s["retained"][0]["decision"] = json!("due")).unwrap_err();
    }

    #[test]
    fn missing_old_or_unreadable_data_refuses() {
        for (what, edit) in [
            (
                "old answer",
                Box::new(|s: &mut Value| s["generatedAt"] = json!(at(-61.0)))
                    as Box<dyn Fn(&mut Value)>,
            ),
            (
                "answer from the future",
                Box::new(|s| s["generatedAt"] = json!(at(61.0))),
            ),
            ("no time", Box::new(|s| s["generatedAt"] = Value::Null)),
            (
                "no due time",
                Box::new(|s| s["retained"][1]["dueAt"] = Value::Null),
            ),
            (
                "unreadable due time",
                Box::new(|s| s["retained"][1]["dueAt"] = json!("soon")),
            ),
            (
                "no word on the refresh token",
                Box::new(|s| s["retained"][1]["hasRefreshToken"] = Value::Null),
            ),
            (
                "an unreadable seat",
                Box::new(|s| s["unreadable"] = json!([{"status": -25308}])),
            ),
            (
                "no unreadable list",
                Box::new(|s| s["unreadable"] = Value::Null),
            ),
            ("no seat list", Box::new(|s| s["retained"] = Value::Null)),
            (
                "an empty seat list",
                Box::new(|s| s["retained"] = json!([])),
            ),
            (
                "no word on retention",
                Box::new(|s| s["retentionEnabled"] = Value::Null),
            ),
        ] {
            assert!(check(edit).is_err(), "accepted: {what}");
        }
        for text in [
            "",
            "not json\n",
            "{\"id\":2,\"error\":{\"code\":-1}}\n",
            "{\"id\":2,\"result\":{\"isError\":true}}\n",
        ] {
            assert!(
                swift_renewal_idle(text, SPARE, NOW).is_err(),
                "accepted: {text:?}"
            );
        }
    }
}
