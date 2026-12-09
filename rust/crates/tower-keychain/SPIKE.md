# Keychain spike: what the Rust port must reproduce

Extracted from `Sources/Tower/Core.swift` (active login reads) and
`Sources/Tower/AccountRefresh.swift` (seat retention writes). Issue #75.

## Two keychains, two trust models

| | active login item | Tower seat items |
|---|---|---|
| owner | Claude Code CLI | Tower itself |
| ACL trusts | `/usr/bin/security` (Apple-signed) | Tower's own designated requirement only |
| Tower reads via | shell out to `/usr/bin/security` | direct SecItemCopyMatching (in-process, silent once retained) |
| writes | never Tower's | SecItemAdd / SecItemUpdate / SecItemDelete |

## Read path (DONE in this crate)

1. `security find-generic-password -s <service> [-a <account>] -w` returns the
   secret on stdout. Exit non-zero on denial or missing item; we treat both as
   no credential and never retry inside a background poll.
2. `security dump-keychain` (no `-d`) lists items without exposing secret bytes.
   Only `genp` class blocks are parsed; `svce`, `acct`, `mdat` attributes only.
3. Scoping: Claude Code 2.1.283+ writes to
   `Claude Code-credentials-<first 8 hex of sha256(configDir)>`.
   A session with a config dir must only read its own service.
4. The `acct` narrowing matters: two items share the service (a tokenless stub
   written under account `unknown` by sessions without `$USER`), and the
   unscoped query returns whichever sorts first. Walk order: preferred account
   first, then newest-modified-first; an item only counts if it parses to a
   credential bearing a non-empty `accessToken`.
5. Credential JSON shape: `{"claudeAiOauth": {accessToken, subscriptionType,
   rateLimitTier, expiresAt (ms!), refreshToken, scopes}}`. expiresAt is
   milliseconds; divided by 1000.
6. `noCredentialDetail` UX: when items exist but none parses, report count and
   account names (metadata, never secret bytes).

## Write path (DONE: ffi.rs + seats.rs, live-verified)

The seat retention path cannot shell out, because trusting
`/usr/bin/security` in the ACL would let ANY process read seat tokens without a
prompt. The Swift app uses `SecAccessCreate` + `SecTrustedApplicationCreateFromPath`
trust list limited to the running build's designated requirement, then
`SecItemAdd` with `kSecAttrAccess`. Rust port needs:

- raw FFI to Security.framework (the `security-framework` crate does not expose
  the legacy `SecAccess` API: it is deprecated by Apple but still the only
  mechanism for per-item trusted-application ACLs on macOS)
- `SecAccessCreate` (10.9+ deprecated, functional), building the trust list with
  `SecTrustedApplicationCreateWithRequirement` or the designated requirement of
  the running code (`SecCodeCopySelf` + `SecCodeCopyDesignatedRequirement`)
- `active-seat.json` with `tokenDigest` = sha256 hex of the access token, so a
  seat can be verified against the active login without storing or comparing
  the token in plaintext
- a bare unsigned dev binary must fail closed: no crash, no prompt, just
  NotRetained

Decision taken: deprecated `SecAccess` via raw FFI, matching Swift exactly.
Proven live on the real login keychain 2026-12-09 (examples/seatwrite.rs):
write with ACL, read through ACL, payload match, delete, verified gone.
Apple Silicon linker ad-hoc signs every binary by default, so dev builds pass
SecStaticCodeCheckValidity; every rebuild is still a new signer, which is why
the Swift repair-and-rewrite pass must port with retention renewal. Still
pending: retrust wiring, renewal, the ACL repair pass, forget-seats.

## Retrust semantics

- Process-wide `SecKeychainSetUserInteractionAllowed(false)` for background
  reads: the daemon never raises the dialog.
- Only the operator's explicit Re-trust verb enables interaction, performs one
  read, and writes the retained seat item with the Tower-only ACL.
- RetrustCooldown: 60s per-process before a second interactive retrust is
  allowed (named error in MCP write refusals).

## Demo mode

`TOWER_DEMO=1` reads credentials from a file in the demo store instead of the
keychain; the Rust port must keep that seam (credential file path in the store
layout) so fixtures can exercise the full rotation pipeline on CI.
