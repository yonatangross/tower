//! The public page carries a drawn example with no user data or vendor art.
#[test]
fn site_shows_the_week_and_explains_the_action() {
    let page = include_str!("../../../../docs/index.html");
    assert!(page.contains("images/week.svg"));
    assert!(page.contains("forecast"));
    assert!(page.contains("Terminal"));
    assert!(!page.contains("images/panel-rust.png"));
    let drawing = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/images/week.svg"
    ))
    .unwrap();
    for cue in ["Forecast", "Full again", "Switch to", "Sign in again"] {
        assert!(drawing.contains(cue), "missing {cue}");
    }
    assert!(!drawing.contains("data:image"));
}

#[test]
fn packaging_excludes_private_artwork() {
    let test = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/test-release-guard.sh"
    );
    let status = std::process::Command::new("/bin/bash")
        .arg(test)
        .status()
        .expect("run packaging guard fixture");
    assert!(status.success());
}

#[test]
fn site_does_not_offer_a_rust_download_before_release() {
    let page = include_str!("../../../../docs/index.html");
    assert!(page.contains("The Rust release is coming"));
    assert!(page.contains("#build-from-source"));
    for obsolete in [
        "/releases/latest",
        "gh release download",
        "Tower-rs.app.zip",
        "v0.2.0",
    ] {
        assert!(!page.contains(obsolete), "unavailable download: {obsolete}");
    }
}
