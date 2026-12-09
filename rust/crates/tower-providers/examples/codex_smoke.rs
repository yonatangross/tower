fn main() {
    let answer = tower_providers::codex::fetch(8, || tower_providers::claude::parse_iso_date("2026-12-09T00:00:00Z").unwrap());
    match answer {
        Some(a) => println!("owner={} captured live", a.owner),
        None => println!("no answer (not signed in, or no CLI)"),
    }
}
