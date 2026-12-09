# Tower, in Rust

The Rust rewrite of Tower. The Swift implementation in `Sources/` remains the shipping
app until every parity gate here passes; this tree is built so the two can run side by
side against the same store format.

## Why

The Swift app grew three UI generations (SwiftUI panel, AppKit shell, a WKWebView
dashboard driven by 913 lines of inline HTML/JS) and the operator experience suffered
for it. The rewrite is Rust end to end: one domain core, one CLI/MCP surface, and a
native macOS shell through `objc2`/`objc2-app-kit`. No Swift, no WKWebView, no inline
JavaScript in the end state.

## Invariants (the product, not the implementation)

Ported from `Sources/Tower/Core.swift` and pinned by tests:

- A reading Tower could not take is **unknown, never zero**.
- A window is **live** only when its capture is under 15 minutes old
  (`FRESHNESS_TTL`); older is stale, missing is unknown.
- A seat is recommendable only when **every ranked window is live**; the window we
  cannot see could be the binding constraint.
- **95% used is capped.** 100% is a hard stop.
- A stale row is an **action** (switch into it and refresh), not a wait. Only capped
  rows are time-gated.
- Money (OpenRouter, TypeSafe, Pi) and agent lanes (Muse, Devin, Antigravity) never
  rank against resetting quota.
- Codex has no 5-hour window; Cursor reports a billing month and two independently
  enforced pools; provider windows are not interchangeable.
- `accounts.json` decodes row by row: one row a newer build cannot read must never
  empty the store.
- Background reads never show the Keychain dialog; only the operator's Re-trust may.
  Keychain access shells out to `/usr/bin/security` because item ACLs evaluate
  against the calling process, and the Apple-signed binary is already trusted.
- Demo mode (`TOWER_DEMO=1` + `TOWER_SUPPORT_DIR`) reads no Keychain item, no
  network, and none of the user's settings.

## Layout

```
rust/
  crates/
    tower-core/    domain model: providers, windows, trust, ranking, resting, advice. No IO.
    tower-store/   support-directory IO: accounts.json, atomic writes, quota mirror.
    tower-mcp/     stdio MCP server: newline-delimited JSON-RPC, read tools.
    tower-cli/     the tower-rs binary: status, mcp, selftest.
  tests/
    fixtures/      invented demo store + sanitized golden MCP outputs from the Swift build.
```

## State of the port

| Piece | State |
|---|---|
| Provider semantics (9 providers) | ported, tested |
| Trust/freshness, effective reset arithmetic | ported, tested |
| Ranking, partition, resting reasons, reopening | ported, tested |
| Advice decision tree (stay/switch/unknown/all resting) | ported, tested |
| Cursor dual pools (Auto unmetered vs Opus metered) | ported, tested |
| Store load/save, atomic writes, row-by-row decode | ported, tested |
| MCP read tools: status, accounts, account, room, advice, resets, freshness | working against fixtures |
| MCP write tools (refresh, retrust, renew, forget, config) | not yet |
| Provider network probes | not yet |
| Keychain seat retention | not yet; design pinned (shell out to `/usr/bin/security`) |
| Pace-aware ranking (`Pace.swift`) | not yet; `no_better` falls back to the percent rule |
| Menubar app, panel, dashboard UI | not yet; mockup approval gate first |

## Verify

```bash
cd rust
cargo build
cargo test          # 29 tests covering the invariants above
```

Run against the invented store:

```bash
python3 ../scripts/demo-store.py /tmp/tower-demo --pi
TOWER_DEMO=1 TOWER_SUPPORT_DIR=/tmp/tower-demo ./target/debug/tower-rs status
TOWER_DEMO=1 TOWER_SUPPORT_DIR=/tmp/tower-demo ./target/debug/tower-rs mcp
```

## Golden fixtures

`tests/fixtures/golden/` holds sanitized outputs captured from the shipping Swift
binary's MCP server. Two caveats:

- Capture timestamps age; parity tests must shift fixture times relative to now
  (see `surface.rs`'s test harness) rather than comparing raw instants.
- The capture was taken with the machine's real roster visible to the store seed;
  every real email and nickname was rewritten to invented `seatN@example.com` rows
  before committing. Never commit real account data.
