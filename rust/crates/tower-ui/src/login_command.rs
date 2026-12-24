//! Clipboard text only. Never execute a command or pass an address to WebKit.
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

pub(crate) fn write(board: &NSPasteboard, text: &str) -> bool {
    board.clearContents();
    board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

const COMMAND: &str = "claude auth login";

/// A deliberately narrow subset of addresses that are a single literal word
/// in the shell. Anything else uses the normal account chooser.
pub(crate) fn command(address: &str) -> String {
    let Some((user, host)) = address.split_once('@') else {
        return COMMAND.into();
    };
    let bounded = |s: &str| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
    };
    if address.len() <= 254
        && user.len() <= 64
        && bounded(user)
        && !user.contains("..")
        && user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".+_-".contains(&c))
        && host.split('.').all(|label| {
            label.len() <= 63
                && bounded(label)
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && host.rsplit_once('.').is_some_and(|(_, suffix)| {
            suffix.len() >= 2 && suffix.bytes().all(|c| c.is_ascii_alphabetic())
        })
    {
        format!("{COMMAND} --email {address}")
    } else {
        COMMAND.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_prefills_only_plain_demo_addresses() {
        let address = ["desk+test", "example.invalid"].join("@");
        assert_eq!(
            command(&address),
            format!("claude auth login --email {address}")
        );
    }

    #[test]
    fn demo_command_round_trips_on_an_isolated_pasteboard() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let address = ["desk", "example.invalid"].join("@");
        assert!(write(&board, &command(&address)));
        let value = board
            .stringForType(unsafe { NSPasteboardTypeString })
            .unwrap();
        assert_eq!(
            value.to_string(),
            format!("claude auth login --email {address}")
        );
        board.clearContents();
    }

    #[test]
    fn hostile_address_falls_back_to_the_bare_command() {
        for user in [
            "work;echo",
            "one two",
            "line\nnext",
            "$(date)",
            "-option",
            "a..b",
            "x@",
        ] {
            assert_eq!(
                command(&[user, "example.invalid"].join("@")),
                "claude auth login"
            );
        }
        for domain in [
            "bad host",
            "bad.test\n",
            "-invalid.test",
            "test..org",
            "test.org;echo",
        ] {
            assert_eq!(command(&["desk", domain].join("@")), "claude auth login");
        }
    }
}
