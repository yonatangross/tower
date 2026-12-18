//! Tower's own Cursor sign-in, ported from the Swift CursorSignIn.swift.
//!
//! A browser sign-in with PKCE: open cursor.com/loginDeepControl with a
//! challenge and a uuid, then poll api2.cursor.sh/auth/poll until it answers
//! the token pair. Nothing here reads a token out of the Cursor app, writes
//! to its database, or trades its credential, so Tower can never sign anyone
//! out of the Cursor app. The access token is a 60 day JWT; renewal at
//! api2.cursor.sh/oauth/token rides the refresh path.

use sha2::{Digest, Sha256};

pub const AUTHORIZE_BASE: &str = "https://cursor.com/loginDeepControl";
pub const POLL_BASE: &str = "https://api2.cursor.sh/auth/poll";
/// OpenUsage's public OAuth client id for this flow (robinebers/openusage, MIT).
pub const CLIENT_ID: &str = "KbZUR41cY7W6zRSdpSUJ7I7mLYBKOCmB";
pub const POLL_INTERVAL_S: u64 = 2;
pub const POLL_TIMEOUT_S: u64 = 300;

/// The keychain home of the pair: one Tower-owned item, exactly where the
/// Swift app keeps it, so a Mac that ran either app reads the same sign-in.
pub const KEYCHAIN_SERVICE: &str = "ai.yonyon.tower.cursor-signin";
pub const KEYCHAIN_ACCOUNT: &str = "cursor";

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
}

pub fn base64url_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

/// S256: base64url(SHA-256(verifier)), no padding.
pub fn challenge_for(verifier: &str) -> String {
    base64url_encode(&Sha256::digest(verifier.as_bytes()))
}

/// Random bytes from the kernel. A failed draw must never become a sign-in,
/// because a verifier of zero bytes would be guessable, so this is Option.
fn random_bytes(n: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut buf)
        .ok()?;
    Some(buf)
}

pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
    pub uuid: String,
}

/// A fresh PKCE pair plus the uuid the poll correlates on.
pub fn new_pkce() -> Option<Pkce> {
    let bytes = random_bytes(32)?;
    let verifier = base64url_encode(&bytes);
    let uuid_bytes = random_bytes(16)?;
    let mut hex = String::with_capacity(36);
    for (i, b) in uuid_bytes.iter().enumerate() {
        if [4, 6, 8, 10].contains(&i) {
            hex.push('-');
        }
        hex.push_str(&format!("{b:02x}"));
    }
    Some(Pkce {
        challenge: challenge_for(&verifier),
        verifier,
        uuid: hex,
    })
}

pub fn authorize_url(challenge: &str, uuid: &str) -> String {
    format!(
        "{AUTHORIZE_BASE}?challenge={challenge}&uuid={uuid}&mode=login&redirectTarget=cli"
    )
}

fn poll_url(uuid: &str, verifier: &str) -> String {
    format!("{POLL_BASE}?uuid={uuid}&verifier={verifier}")
}

pub enum PollStep {
    Pending,
    Complete(Tokens),
    Failed(String),
}

pub fn poll_step(status: u16, body: &[u8]) -> PollStep {
    if status == 404 || status == 202 {
        return PollStep::Pending;
    }
    if !(200..300).contains(&status) {
        return PollStep::Failed(format!("Cursor sign-in failed (HTTP {status})."));
    }
    match serde_json::from_slice::<Tokens>(body) {
        Ok(t) if !t.access_token.is_empty() && !t.refresh_token.is_empty() => {
            PollStep::Complete(t)
        }
        _ => PollStep::Failed("Cursor sign-in answered without a token pair.".to_string()),
    }
}

pub enum SignInResult {
    SignedIn(Tokens),
    Failed(String),
    TimedOut,
}

/// One poll round against the network, or None when the request never got an
/// answer. The seam a test would replace; the live loop is the only caller.
fn poll_once(uuid: &str, verifier: &str) -> Option<(u16, Vec<u8>)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    let resp = agent.get(&poll_url(uuid, verifier)).call();
    match resp {
        Ok(mut r) => {
            let body = r.body_mut().read_to_vec().ok()?;
            Some((r.status().as_u16(), body))
        }
        Err(ureq::Error::StatusCode(code)) => Some((code, Vec::new())),
        Err(_) => None,
    }
}

/// Poll until the pair arrives, the flow fails, or the person never finishes
/// the browser sign-in. Blocking by design: callers run it off-thread.
pub fn poll(uuid: &str, verifier: &str) -> SignInResult {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < POLL_TIMEOUT_S {
        if let Some((status, body)) = poll_once(uuid, verifier) {
            match poll_step(status, &body) {
                PollStep::Complete(t) => return SignInResult::SignedIn(t),
                PollStep::Failed(why) => return SignInResult::Failed(why),
                PollStep::Pending => {}
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(POLL_INTERVAL_S));
    }
    SignInResult::TimedOut
}

/// The whole flow: draw the pair, open the browser, poll, persist. Returns a
/// human sentence either way; the caller surfaces it or logs it. Opens the
/// browser first so the poll covers the whole signing window.
///
/// `save` stores the pair or says why not. It is the caller's, because only the
/// caller has the lock a renewal of the same item holds.
pub fn connect(save: impl FnOnce(&Tokens) -> Result<(), String>) -> Result<String, String> {
    let pkce = new_pkce().ok_or("the system random source failed")?;
    let url = authorize_url(&pkce.challenge, &pkce.uuid);
    let _ = std::process::Command::new("open").arg(&url).spawn();
    settle(poll(&pkce.uuid, &pkce.verifier), save)
}

fn settle(result: SignInResult, save: impl FnOnce(&Tokens) -> Result<(), String>) -> Result<String, String> {
    match result {
        SignInResult::SignedIn(tokens) => match save(&tokens) {
            Ok(()) => Ok("Cursor connected. The next refresh reads it.".to_string()),
            Err(why) => Err(format!("Cursor signed in, but that did not save ({why}). Connect Cursor in Tower again.")),
        },
        SignInResult::Failed(why) => Err(why),
        SignInResult::TimedOut => {
            Err("Cursor sign-in timed out; the browser flow never finished.".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_means_saved() {
        let pair = || SignInResult::SignedIn(Tokens { access_token: "a".into(), refresh_token: "r".into() });
        assert!(settle(pair(), |t| (t.refresh_token == "r").then_some(()).ok_or("wrong pair".into())).is_ok());
        let failed = settle(pair(), |_| Err("-25293".into())).unwrap_err();
        assert!(failed.contains("did not save (-25293)"), "{failed}");
        assert!(settle(SignInResult::TimedOut, |_| panic!("nothing to save")).is_err());
    }

    #[test]
    fn challenge_is_s256_base64url() {
        // RFC 7636 appendix B vector.
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(challenge_for(v), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn authorize_url_carries_the_query() {
        let url = authorize_url("chall", "uuid-1");
        assert!(url.starts_with(AUTHORIZE_BASE));
        for piece in ["challenge=chall", "uuid=uuid-1", "mode=login", "redirectTarget=cli"] {
            assert!(url.contains(piece), "missing {piece}");
        }
    }

    #[test]
    fn poll_step_reads_the_three_states() {
        assert!(matches!(poll_step(404, b""), PollStep::Pending));
        assert!(matches!(poll_step(202, b""), PollStep::Pending));
        assert!(matches!(poll_step(500, b""), PollStep::Failed(_)));
        let body = br#"{"accessToken":"a","refreshToken":"r"}"#;
        match poll_step(200, body) {
            PollStep::Complete(t) => {
                assert_eq!(t.access_token, "a");
                assert_eq!(t.refresh_token, "r");
            }
            _ => panic!("complete expected"),
        }
        let empty = br#"{"accessToken":"","refreshToken":"r"}"#;
        assert!(matches!(poll_step(200, empty), PollStep::Failed(_)));
    }

    #[test]
    fn tokens_serialize_camel_case_like_swift() {
        let t = Tokens {
            access_token: "a".into(),
            refresh_token: "r".into(),
        };
        let json = serde_json::to_string(&t).unwrap();
        assert!(json.contains("accessToken"));
        assert!(json.contains("refreshToken"));
    }

    #[test]
    fn pkce_pairs_are_shaped() {
        let p = new_pkce().expect("urandom exists on macOS");
        assert!(!p.verifier.is_empty());
        assert_eq!(p.challenge, challenge_for(&p.verifier));
        assert_eq!(p.uuid.len(), 36);
        assert!(!p.verifier.contains('='));
    }
}
