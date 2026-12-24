# Security

## Reporting a vulnerability

Please report security problems privately through GitHub's
**Report a vulnerability** button on this repository (Security tab), not in a
public issue. Expect a first answer within a week.

## What Tower touches

| Item | Access |
| --- | --- |
| Claude Code credential (`Claude Code-credentials` in the login Keychain) | read, through Apple's `/usr/bin/security` |
| Remembered Claude seats | Tower reads and writes its own login Keychain items as described below |
| `~/.claude.json`, Claude Code settings and transcripts | read |
| Codex and Cursor | Reads Codex sign-in state and Cursor’s local account label. Tower stores and renews its own Cursor sign-in in the Keychain |
| `~/Library/Application Support/Tower/` | read and write (usage store, settings) |
| `$CLAUDE_CONFIG_DIR/quota-cache.json` (default `~/.claude`) | write (a copy of the usage store) |
| Network | the providers' own APIs only: Anthropic, OpenAI, Cursor, OpenRouter |

Tower never stores the OpenRouter key. It runs your configured command or
reads `OPENROUTER_API_KEY` on each poll.

## Claude sign-ins

Tower reads the active Claude Code login to check usage. Claude Code renews
that login. A remembered seat is a separate copy that lets Tower check usage
after you switch accounts.

- **Swift app.** With **Remember Claude seats** on, Tower saves a verified
  seat’s access token and its refresh token, when available, in a
  `Tower-seats-v2` Keychain bundle for the signing identity. Turning the
  switch off in Settings deletes Tower’s bundles and older individual seat
  items before disabling retention. With retention off, Swift checks only
  the active login. Other accounts can still show their last readings.
  **Forget** performs the same deletion without changing the switch.
- **Rust app.** Tower uses individual `Tower-seat-*` Keychain items.
  **Re-trust** can copy seats from a Swift bundle. Copied seats stay on
  hold for renewal until `tower-rs switch-final`. Rust has no Remember
  switch. Its background refresh can still read and renew eligible items
  that remain, even if the Swift preference is off. Rust’s **Forget**
  operation deletes individual seat items. It leaves Swift bundles intact,
  so a later **Re-trust** can copy those seats again.

Neither Forget operation signs you out of Claude Code or erases usage history.
Check for a deletion error before assuming a seat is gone.

Tower sends a remembered seat’s refresh token to Anthropic only when it can
verify that a different account is active and the seat is eligible for renewal.
It can renew within 30 minutes of expiry, when expiry is unknown, or after an
authorization failure (HTTP 401). It saves the replacement credentials in the
Keychain. If Tower cannot verify the active account, it skips renewal.

## What an unlocked Mac session exposes

Someone using your session can read saved account details, usage and reset
times. The usage files do not contain Claude token pairs. Keychain access
depends on each item’s permissions. If the active login trusts Apple’s
`security` utility, other software running as you may also be able to read
that login. Tower creates its own items with access restricted to Tower.
Remembering seats increases what someone with access to those items could
use, including the ability to renew sign-ins after access tokens expire.

## Supported versions

Only the latest release gets fixes.
