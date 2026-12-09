//! Live seat-write verification: write a fake seat item to the real login
//! keychain, read it back through the ACL, then delete it. Run only against a
//! signed binary (`codesign -s -`); an unsigned build must fail closed before
//! any write. The item uses an `.invalid` address so it can never collide with
//! a real seat.

use tower_keychain::seats;

fn main() {
    let email = "ffi-probe@example.invalid";
    let service = seats::seat_service(email);
    let label = seats::OWNERSHIP_MARKER;
    let payload = b"{\"probe\":true}";

    println!("signed: {}", seats::running_signed());

    match seats::write_seat(&service, email, label, payload) {
        Some(err) => {
            println!("write refused: {err}");
            std::process::exit(if seats::running_signed() { 1 } else { 2 });
        }
        None => println!("write: ok"),
    }

    let readout = seats::read_seats(false).expect("scan");
    let found = readout
        .records
        .iter()
        .find(|r| r.service == service && r.account == email);
    match found {
        Some(rec) if rec.data == payload => println!("read: ok, payload matches"),
        Some(_) => println!("read: ITEM PRESENT BUT PAYLOAD MISMATCH"),
        None => println!("read: item not found in scan"),
    }
    println!("unreadable: {}", readout.unreadable.len());

    match seats::remove_seat(&service, email, label) {
        Some(err) => {
            println!("delete failed: {err}");
            std::process::exit(1);
        }
        None => println!("delete: ok"),
    }

    let after = seats::read_seats(false).expect("scan");
    if after.records.iter().any(|r| r.service == service) {
        println!("delete verification: ITEM STILL PRESENT");
        std::process::exit(1);
    }
    println!("delete verification: gone");
}
