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
use tower_providers::claude::{parse_iso_date, RENEW_LEAD_SECS};

/// An answer older than this says nothing about now.
const ANSWER_TTL_SECS: f64 = 60.0;
/// The app polls every five minutes; give a due seat two polls to renew.
const AFTER_DUE_SECS: f64 = 600.0;

/// Ok with a line to print when no seat falls due within `spare_secs`; Err with
/// why not and when to try again. `answer` is the output of `tower mcp` for one
/// `tower_seats` call with id 2 and one `tower_accounts` call with id 3. No seat
/// is named: the text may be shared.
pub fn swift_renewal_idle(answer: &str, spare_secs: f64, now_unix: f64) -> Result<String, String> {
    let again = "try again in a few minutes";
    let seats = &reply(answer, 2).ok_or(format!("the Swift app did not answer tower_seats; {again}"))?;

    let at = made_now(seats, now_unix).ok_or(format!("the Swift app's seat list is not from now; {again}"))?;
    let retention = seats["retentionEnabled"]
        .as_bool()
        .ok_or("the Swift app did not say whether it remembers seats")?;
    let retained = seats["retained"].as_array().ok_or("the Swift app gave no list of remembered seats")?;
    let unreadable = seats["unreadable"].as_array().ok_or("the Swift app did not say which seats it cannot read")?;
    if !unreadable.is_empty() {
        return Err(format!(
            "the Swift app cannot read {} of its seats, so their due times are unknown; press Re-trust in its panel first",
            unreadable.len()
        ));
    }
    if retained.is_empty() && !retention {
        return Ok("the Swift app remembers no seats, so it renews none".into());
    }
    if retained.is_empty() {
        return Err("the Swift app remembers seats but lists none; press Re-trust in its panel first".into());
    }

    let mut listed: Vec<String> = Vec::new();
    let mut services: Vec<&str> = Vec::new();
    let mut blocked_until: Option<f64> = None;
    let mut blocking = 0;
    for (n, seat) in retained.iter().enumerate() {
        let (email, due) = read_row(seat, at)
            .ok_or(format!("the Swift app's entry for seat {} of {} makes no sense; {again}", n + 1, retained.len()))?;
        let service = seat["service"].as_str().unwrap_or_default();
        if listed.contains(&email) || services.contains(&service) {
            return Err(format!("the Swift app lists one seat twice; {again}"));
        }
        listed.push(email);
        services.push(service);
        let Some(due) = due else { continue };
        // Its own verdict counts as well as the clock, in case they disagree.
        if due < now_unix + spare_secs || seat["decision"] == "due" {
            blocking += 1;
            let free = due.max(now_unix) + AFTER_DUE_SECS;
            blocked_until = Some(blocked_until.map_or(free, |t: f64| t.max(free)));
        }
    }
    let accounts = reply(answer, 3).ok_or(format!("the Swift app did not answer tower_accounts; {again}"))?;
    made_now(&accounts, now_unix).ok_or(format!("the Swift app's account list is not from now; {again}"))?;
    nothing_left_out(&accounts["accounts"], &listed)?;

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

/// One tool's structured answer, or None when it is missing or an error.
fn reply(answer: &str, id: u64) -> Option<Value> {
    let mut replies = answer
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["id"] == id);
    // Two answers to one question: neither can be believed.
    let (mut reply, None) = (replies.next()?, replies.next()) else { return None };
    if !reply["error"].is_null() || reply["result"]["isError"] == true || !reply["result"]["structuredContent"].is_object() {
        return None;
    }
    Some(reply["result"]["structuredContent"].take())
}

fn date(v: &Value) -> Option<f64> {
    v.as_str().and_then(parse_iso_date).map(apple_to_unix)
}

/// When an answer was made, if that is now.
fn made_now(answer: &Value, now_unix: f64) -> Option<f64> {
    date(&answer["generatedAt"]).filter(|at| (now_unix - at).abs() <= ANSWER_TTL_SECS)
}

/// An address as the key two lists are compared by. Not a full check: enough that
/// a blank or a fragment never counts as somebody.
fn identity(v: &Value) -> Option<String> {
    let email = v.as_str()?;
    let (name, domain) = email.split_once('@')?;
    let whole = !name.is_empty() && !domain.is_empty() && !domain.contains('@') && !email.contains(char::is_whitespace);
    whole.then(|| email.to_lowercase())
}

/// Whose seat this is and when it falls due (None: it cannot renew). Refuses a
/// row that names nobody, or whose token, decision, expiry and due time
/// contradict each other: the Swift app never writes one, so something was
/// misread. `at` is when the list was made.
fn read_row(seat: &Value, at: f64) -> Option<(String, Option<f64>)> {
    let email = identity(&seat["email"])?;
    seat["service"].as_str().filter(|s| !s.trim().is_empty())?;
    let expires = match &seat["expiresAt"] {
        Value::Null => None,
        v => Some(date(v)?),
    };
    // The same clock wrote both, a moment apart at most.
    let expired = seat["expired"].as_bool()?;
    if expired != expires.is_none_or(|e| e <= at) && !expires.is_some_and(|e| (e - at).abs() <= 2.0) {
        return None;
    }
    let decision = seat["decision"].as_str()?;
    let due = match (seat["hasRefreshToken"].as_bool()?, decision) {
        (true, "fresh" | "due" | "activeSeat" | "possiblyActive") => Some(date(&seat["dueAt"])?),
        (false, "noRefreshToken" | "activeSeat" | "possiblyActive") if seat["dueAt"].is_null() => None,
        _ => return None,
    };
    if due.is_some_and(|d| !expires.is_some_and(|e| (e - RENEW_LEAD_SECS - d).abs() <= 1.0)) {
        return None;
    }
    Some((email, due))
}

/// Every Claude account the Swift app shows must be in its seat list, except the
/// login the CLI holds and one it says is plainly signed out: those have no seat
/// to renew. A "needs login" with a reason behind it did have one.
fn nothing_left_out(accounts: &Value, listed: &[String]) -> Result<(), String> {
    let unclear = "the Swift app's account list does not say enough to check its seats against";
    let rows = accounts.as_array().ok_or(unclear)?;
    let (mut seen, mut missing, mut logins) = (Vec::new(), 0, 0);
    for row in rows {
        if row["provider"].as_str().ok_or(unclear)? != "claude" {
            continue;
        }
        let email = identity(&row["email"]).ok_or(unclear)?;
        if seen.contains(&email) {
            return Err(unclear.into());
        }
        let active = row["isActive"].as_bool().ok_or(unclear)?;
        logins += usize::from(active);
        let signed_out = row["needsLogin"].as_bool().ok_or(unclear)? && row["lastError"] == "needs login";
        if !active && !signed_out && !listed.contains(&email) {
            missing += 1;
        }
        seen.push(email);
    }
    // The CLI holds one login. Two would each excuse an account from the list.
    if seen.is_empty() || logins > 1 {
        return Err(unclear.into());
    }
    if missing > 0 {
        return Err(format!(
            "the Swift app lists no seat for {missing} of its {} Claude accounts, so their due times are unknown; \
             press Re-trust in its panel first",
            seen.len()
        ));
    }
    Ok(())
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

    fn seat(email: &str, due_in: f64) -> Value {
        json!({"email": email, "service": format!("svc-{email}"), "hasRefreshToken": true, "decision": "fresh",
            "dueAt": at(due_in), "expiresAt": at(due_in + 1_800.0), "expired": due_in + 1_800.0 <= 0.0})
    }

    fn no_token(decision: &str) -> Value {
        json!({"email": "a@example.com", "service": "svc-a", "hasRefreshToken": false, "decision": decision, "dueAt": null,
            "expiresAt": at(-60.0), "expired": true})
    }

    fn account(email: &str) -> Value {
        json!({"provider": "claude", "email": email, "isActive": false, "needsLogin": false, "lastError": null})
    }

    fn answer(seats: &Value, accounts: &Value) -> String {
        format!(
            "{}\n{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "result": {}}),
            json!({"jsonrpc": "2.0", "id": 2, "result": {"structuredContent": seats}}),
            json!({"jsonrpc": "2.0", "id": 3, "result": {"structuredContent": {"generatedAt": at(-2.0), "accounts": accounts}}})
        )
    }

    fn two_seats() -> Value {
        json!({
            "generatedAt": at(-2.0), "retentionEnabled": true, "unreadable": [],
            "retained": [seat("a@example.com", 7_000.0), seat("b@example.com", SPARE + 1.0)],
        })
    }

    fn two_accounts() -> Value {
        json!([account("a@example.com"), account("b@example.com"), {"provider": "codex", "email": "other@example.com"}])
    }

    fn check(edit: impl FnOnce(&mut Value)) -> Result<String, String> {
        let mut seats = two_seats();
        edit(&mut seats);
        swift_renewal_idle(&answer(&seats, &two_accounts()), SPARE, NOW)
    }

    fn check_accounts(edit: impl FnOnce(&mut Value)) -> Result<String, String> {
        let mut accounts = two_accounts();
        edit(&mut accounts);
        swift_renewal_idle(&answer(&two_seats(), &accounts), SPARE, NOW)
    }

    #[test]
    fn every_seat_well_before_its_due_time_is_accepted() {
        let said = check(|_| {}).unwrap();
        assert!(said.contains("next 10 minutes (2 remembered)"), "{said}");
        // A seat that cannot renew is at no risk, however old it is.
        check(|s| s["retained"][0] = no_token("noRefreshToken")).unwrap();
        let none = json!({"generatedAt": at(-2.0), "retentionEnabled": false, "retained": [], "unreadable": []});
        swift_renewal_idle(&answer(&none, &two_accounts()), SPARE, NOW).unwrap();
    }

    #[test]
    fn a_seat_due_now_or_soon_refuses_and_says_when_to_try_again() {
        let soon = check(|s| s["retained"][0] = seat("a@example.com", SPARE - 1.0)).unwrap_err();
        assert!(soon.contains("1 of 2") && soon.contains("about 20 minutes"), "{soon}");
        let overdue = check(|s| s["retained"][0] = seat("a@example.com", -400.0)).unwrap_err();
        assert!(overdue.contains("about 10 minutes"), "{overdue}");
        assert!(!overdue.contains('@'), "no seat is named");
        // The seat the CLI holds counts like any other.
        check(|s| {
            s["retained"][0] = seat("a@example.com", -400.0);
            s["retained"][0]["decision"] = json!("activeSeat");
        })
        .unwrap_err();
        check(|s| s["retained"][0]["decision"] = json!("due")).unwrap_err();
    }

    #[test]
    fn missing_old_or_unreadable_data_refuses() {
        for (field, value) in [
            ("generatedAt", json!(at(-61.0))),
            ("generatedAt", json!(at(61.0))),
            ("generatedAt", Value::Null),
            ("unreadable", json!([{"status": -25308}])),
            ("unreadable", Value::Null),
            ("retained", Value::Null),
            ("retained", json!([])),
            ("retentionEnabled", Value::Null),
        ] {
            assert!(check(|s| s[field] = value.clone()).is_err(), "accepted: {field} = {value}");
        }
        for text in ["", "not json\n", "{\"id\":2,\"error\":{\"code\":-1}}\n", "{\"id\":2,\"result\":{\"isError\":true}}\n"] {
            assert!(swift_renewal_idle(text, SPARE, NOW).is_err(), "accepted: {text:?}");
        }
    }

    /// A row that does not say whose it is, or contradicts itself, is not a
    /// reading: it cannot vouch for the seat.
    #[test]
    fn a_row_that_makes_no_sense_refuses() {
        let mut accepted = Vec::new();
        for (field, value) in [
            ("email", json!("")),
            ("email", Value::Null),
            ("email", json!("B@example.com")),
            ("email", json!("@")),
            ("email", json!("a@")),
            ("email", json!("@example.com")),
            ("email", json!("a@b@example.com")),
            ("email", json!("a b@example.com")),
            ("service", json!("  ")),
            ("service", json!("svc-b@example.com")),
            ("expired", Value::Null),
            ("expired", json!(true)),
            ("expiresAt", Value::Null),
            ("expiresAt", json!("soon")),
            ("expiresAt", json!(at(60.0))),
            ("service", json!("")),
            ("service", Value::Null),
            ("hasRefreshToken", Value::Null),
            ("decision", Value::Null),
            ("decision", json!("notRetained")),
            ("decision", json!("something new")),
            ("decision", json!("noRefreshToken")),
            ("dueAt", Value::Null),
            ("dueAt", json!("soon")),
            ("dueAt", json!("2027-02-31T00:00:00Z")),
            ("dueAt", json!("2027-01-15T25:00:00Z")),
        ] {
            if check(|s| s["retained"][0][field] = value.clone()).is_ok() {
                accepted.push(format!("{field} = {value}"));
            }
        }
        // No refresh token, yet due: one of the two is wrong.
        for decision in ["due", "fresh"] {
            if check(|s| s["retained"][0] = no_token(decision)).is_ok() {
                accepted.push(format!("no refresh token and {decision}"));
            }
        }
        assert!(accepted.is_empty(), "accepted: {accepted:#?}");
    }

    /// A seat missing from the list says nothing about itself, so the list is
    /// checked against the accounts the same app reads.
    #[test]
    fn a_list_that_leaves_an_account_out_refuses() {
        check_accounts(|_| {}).unwrap();
        let missing = check_accounts(|a| a[2] = account("c@example.com")).unwrap_err();
        assert!(missing.contains("1 of its 3 Claude accounts"), "{missing}");
        // The CLI's own login, and one the app says is signed out, have no seat.
        check_accounts(|a| {
            a[2] = account("c@example.com");
            a[2]["isActive"] = json!(true);
        })
        .unwrap();
        let signed_out = |why: &str| {
            check_accounts(|a| {
                a[2] = account("c@example.com");
                a[2]["needsLogin"] = json!(true);
                a[2]["lastError"] = json!(why);
            })
        };
        signed_out("needs login").unwrap();
        signed_out("needs login: token renewal failed: offline").unwrap_err();
        let two_active = check_accounts(|a| {
            a[0]["isActive"] = json!(true);
            a[1]["isActive"] = json!(true);
        });
        assert!(two_active.is_err(), "accepted: two logins at once");
        assert!(check_accounts(|a| a[2] = account("B@example.com")).is_err(), "accepted: one account twice");
        assert!(check_accounts(|a| a[2] = account("@")).is_err(), "accepted: an account named @");
        for (when, value) in [("old", json!(at(-61.0))), ("later", json!(at(61.0))), ("no time", Value::Null)] {
            let all = answer(&two_seats(), &two_accounts());
            let mut lines: Vec<Value> = all.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            lines[2]["result"]["structuredContent"]["generatedAt"] = value;
            let text = lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
            assert!(swift_renewal_idle(&text, SPARE, NOW).is_err(), "accepted: an account list that is {when}");
        }
        for broken in [json!(null), json!([]), json!([{"provider": "claude"}]), json!([{"email": "a@example.com"}])] {
            assert!(check_accounts(|a| *a = broken.clone()).is_err(), "accepted: {broken}");
        }
        let all = answer(&two_seats(), &two_accounts());
        let with_error = all.replace("\"id\":2,", "\"error\":{\"code\":-1},\"id\":2,");
        assert!(with_error != all && swift_renewal_idle(&with_error, SPARE, NOW).is_err(), "accepted: an error beside a result");
        for line in all.lines().skip(1) {
            let twice = format!("{all}{line}\n");
            assert!(swift_renewal_idle(&twice, SPARE, NOW).is_err(), "accepted: the same question answered twice");
        }
        let no_accounts = all.lines().take(2).collect::<Vec<_>>().join("\n");
        assert!(swift_renewal_idle(&no_accounts, SPARE, NOW).is_err(), "accepted: no account list");
    }
}
