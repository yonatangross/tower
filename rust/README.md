# Tower, in Rust

The Rust Tower: the app the operator runs every day, and the one the repository front
page leads with. It is **not** at full parity with the Swift implementation in
`Sources/`, which stays as the legacy app until the "Not yet" rows below are done. The
two read the same store format and can be installed side by side (`Tower-rs.app` is
`ai.yonyon.tower.rs`).

## Why

The Swift app grew three UI generations (SwiftUI panel, AppKit shell, a WKWebView
dashboard driven by 913 lines of inline HTML/JS) and the operator experience suffered
for it. The rewrite is Rust end to end: one domain core, one CLI/MCP surface, and a
native macOS shell through `objc2`/`objc2-app-kit`. No Swift. The panel is the one
web part. A self-contained page (`crates/tower-ui/assets/panel.html`) receives
JSON from the host in a locked-down WKWebView. The [headline cases](crates/tower-ui/HEADLINES.md)
describe when the weekly chart can show a forecast. Clipboard commands stay
in the native host. The page refers to an action by its feed revision and index.

Builds show tool names by default. For local artwork, set `TOWER_BRAND_MARKS_DIR`
at build time to a directory of trusted monochrome SVGs named by provider key
(for example `claude.svg` and `codex.svg`). The build embeds the supplied marks.
Keep third-party artwork outside this repository.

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
- The active Claude Code login is read by /usr/bin/security. A first read
  can prompt. A refusal or 15 seconds without an answer pauses that item
  until its modification date changes or you press **Re-trust**. A missing
  item (exit 44) and a locked Keychain do not count as refusals.
- Tower reads retained Claude items and its Cursor sign-in silently. Refused
  retained items say **needs your click**. Re-trust is available from the
  panel or an interactive terminal, never through MCP. Pauses are shared
  across launches when saved. If saving fails the process keeps them in memory.
- Demo mode (`TOWER_DEMO=1` + `TOWER_SUPPORT_DIR`) reads no Keychain item, no
  network, and none of the user's settings.

## Layout

```
rust/
  crates/
    tower-core/       domain model: providers, windows, trust, ranking, pace, advice. No IO.
    tower-store/      support-directory IO: accounts.json, atomic writes, quota mirror.
    tower-keychain/   Keychain seat items, login lookup, preferences domain (FFI).
    tower-providers/  Claude, Codex, Cursor (with PKCE sign-in) and OpenRouter probes.
    tower-refresh/    the refresh cycle: roster walk, seat renewal, provider folds.
    tower-mcp/        stdio MCP server: newline-delimited JSON-RPC, tools.
    tower-ui/         the menu bar app: status item, panel, feed builder.
    tower-cli/        the tower-rs binary: status, mcp, ui, refresh, retrust, rotate, switch, selftest.
  scripts/            build-app-rs.sh, package-release.sh, test-package.sh, panel-shot.sh
  tests/
    fixtures/         invented demo store + sanitized golden MCP outputs from the Swift build.
```

## State of the port

Checked on 2026-12-17. Re-check before quoting it.

| Piece | State |
|---|---|
| Provider semantics (9 providers) | ported, tested |
| Trust/freshness, effective reset arithmetic | ported, tested |
| Ranking, partition, resting reasons, reopening, pace-aware ranking | ported, tested |
| Advice decision tree (stay/switch/unknown/all resting) | ported, tested |
| Cursor dual pools (Auto unmetered vs Opus metered) | ported, tested |
| Store load/save, atomic writes, row-by-row decode | ported, tested |
| Provider probes: Claude, Codex (live app-server), Cursor, OpenRouter | working |
| Renewal of remembered seats from the refresh token, one process at a time | working |
| Seats the Swift app remembers (its v2 bundle) | copied into this app's own items, only on Re-trust; the bundle is never written. A seat already here is replaced only while its renewal hold is on, when the Swift app's version must be the live one; once this app may have renewed it, the seat here stays (a later expiry does not prove a later token). When two bundles disagree on any seat, Re-trust copies nothing. While a Re-trust has not ended, no seat renews. A copied seat is not renewed until `tower-rs switch-final`: until then the Swift app still holds a working refresh token for it. Re-trust saves the hold before it copies any seat, under the seat lock; without that lock no seat is read, copied, renewed or removed; Forget reads the keychain fresh, never the scan cache. A demo store does no seat work at all. A hold file that will not read holds every seat |
| A renewed token that did not save | named on the seat's row; `tower_renew` answers NotSaved |
| The CLI credential read through `/usr/bin/security` | bounded at 15 s, so a dialog nobody answers cannot stall a poll |
| Remembering a seat on its first sign-in | **not yet** |
| `active-seat.json`, written only from a live profile fetch | working |
| Quota mirror `~/.claude/quota-cache.json`, written on every save; an expired window is a marked 0 | working, tested |
| Start at login: `tower-rs login-item on`, `off`, `status` | working |
| One menu bar app at a time, Rust or Swift: it holds both apps' instance locks, does not start without them, and does not start while a Swift Tower runs (by bundle id; a demo store may) | working, tested on the built binary |
| Menu bar app, panel (approved design v3), Cursor connect, manual credit entry | working |
| Panel hotkey `cmd+.` (also the macOS "cancel" key, taken over while Tower runs), Esc and click outside close it; a demo store uses `ctrl+option+cmd+.` | working: rules and the panel class are tested; the key press and a real outside click were not automated |
| `Tower-rs.app` packaging, ad hoc signed, release artifact workflow | working |
| MCP tools: status, accounts, account, room, advice, resets, freshness, alerts, refresh, renew, forget_seats, alert_ack (12) | working |
| MCP tools: config_get, config_set, coverage, lanes, openrouter_history, panelshot, rotate, seats, selftest, sessions (10) | **not yet** (`rotate` is the CLI verb `tower-rs rotate`) |
| MCP resources `accounts/{id}`, `config`, `surface`; MCP prompts | **not yet** (the server advertises `prompts` but answers "method not found") |
| Agent lanes: Devin (its CLI's status cache) and Antigravity (`agy -p /quota`) rows | working |
| Agent lanes: Muse, Cursor CLI, Pi; live Claude Code sessions | **not yet** (the provider enum exists, no readers) |
| Threshold notifications, self-updater, OpenRouter history | **not yet** |
| `tower-rs selftest` | stub; the checks run under `cargo test` |

The parity gate is this table: the Swift app is retired when no row reads "not yet",
or the operator drops a row by name. Until then the README says "Rust is the app we
run, with gaps" and lists them; it never claims parity.

Known small defects found while preparing the front page, not fixed here: the codex
provider row can print an empty segment (`1 seat ·  · 65% left`), and a long credit
age string wraps in the credits column.

## Verify

```bash
cd rust
cargo build
cargo test --workspace            # covers the invariants above
cargo clippy --workspace -- -D warnings
```

Three `tower-keychain` prefs tests (`write_read_remove_round_trip` and two domain
fallback tests) write to the real CFPreferences domain under test-namespaced keys. They
fail inside a sandbox that denies `~/Library/Preferences` (measured 2026-12-18: 263 pass,
those 3 fail, nothing else); run the suite unsandboxed.

`tower-store` checks the fields the local readers take from the quota mirror. To run
a real prompt hook on a file this build wrote, in a scratch home:

```bash
TOWER_QUOTA_HOOK=<path to the hook> cargo test -p tower-store quota_hook -- --nocapture
```

Run against the invented store:

```bash
python3 ../scripts/demo-store.py /tmp/tower-demo --pi
TOWER_DEMO=1 TOWER_SUPPORT_DIR=/tmp/tower-demo ./target/debug/tower-rs status
TOWER_DEMO=1 TOWER_SUPPORT_DIR=/tmp/tower-demo ./target/debug/tower-rs mcp
```

## Switching a Mac from the Swift app

You quit the app and turn its login item off. `tower-rs` only reads, refuses whatever it
cannot read, and then changes one link: `~/.local/bin/tower`. Follow the
[installation instructions](../README.md#install) for `Tower-rs.app` first.

1. Ask whether this is a good moment. It changes nothing:

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs switch check
   ```

2. Quit **Tower** from its menu, turn it off in System Settings > General > Login Items
   & Extensions, then open the Rust app:

   ```bash
   open ~/Applications/Tower-rs.app
   ```

3. Point `tower` at the Rust app:

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs switch
   ```

4. Let the Rust app start at login, so that it comes back by itself:

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs login-item on
   ```

   Then log out of the Mac and in again. That ends every `tower mcp` server that still runs
   the Swift app. The Rust app comes back, and if Tower does not, that is the proof that
   its login item is off: nothing else can see it.

5. Copy the seats. Choose Allow, not Always Allow:

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs retrust
   ```

   If it says that a seat was not copied, run it again. If it says "Keep using the Swift
   app", stop here and take the way back below: until a Re-trust ends, this app renews no
   seat, the ones `switch-final` released included.

6. When you are sure you will not go back, let the Rust app renew the seats. It refuses
   while anything runs the Swift app or could start it, and after a Re-trust that did not
   copy every seat:

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs switch-final
   ```

Steps 3 and 6, and the way back, refuse while any enabled LaunchAgent **mentions Tower**
(or the Swift app's older bundle id, `claude-limits`), whatever it does, and print its
path. Only the file that `login-item on` writes is let through. A shared `tower mcp`
server started by a LaunchAgent counts too. Turn it off, or move the file out of
`~/Library/LaunchAgents` to a folder you will find again. After the last step, put back
only a file you have read and that starts the Rust app (`tower-rs`, or the `tower` link,
which now leads to it). A file that names the Swift app stays out: it would start the
Swift app beside the Rust one, and both would renew the same seats.

**The way back**, from any step:

1. Quit **Tower-rs** from its menu, then stop it from starting at login:

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs login-item off
   ```

2. Close every Claude Code, Codex and Cursor session that uses Tower, then point `tower`
   at the Swift app from a plain terminal. It refuses while any `tower mcp` server still
   runs the Rust app: such a server would renew the same seats as the Swift app. It looks
   once more after the move. If any Rust process started meanwhile, or that look does not
   read, it puts the link back to the Rust app and refuses: close what it names and run
   it again.

   The way back moves only the `tower` link. An MCP registration that names `tower-rs`
   itself (as in the install steps: `~/.local/bin/tower-rs mcp`) still starts the Rust
   app afterwards, beside the Swift one. Remove such registrations from Claude Code, Codex
   and Cursor before this step, or point them at `~/.local/bin/tower`.

   ```bash
   ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs switch back
   ```

3. If you moved Tower's LaunchAgent file, move it back into `~/Library/LaunchAgents`. Turn
   Tower on in System Settings > General > Login Items & Extensions, then open it:

   ```bash
   open ~/Applications/Tower.app
   ```

4. Log out and in once. If Tower comes back, its start at login is restored.

Before `switch-final` this costs no sign-in. After it, each remembered seat needs one.

**Two costs that cannot be ruled out**, each one sign-in for one seat:

- An early renewal at the moment you quit Tower. The Swift app also renews a seat when the
  provider rejects its token early, and nothing outside it can see that.
- A forced end (SIGKILL, a crash, a power loss) of either app between the provider's
  answer and the save of the new token.

**Known limit: some Macs cannot be switched.** Re-trust changes nothing and says to keep
using the Swift app when two builds of the Swift app saved different versions of a seat,
when one of their saved bundles does not read, or when a seat item here is not exactly the
account it names. Nothing outside the two apps can tell which version is live, so there is
no repair to try. In particular, do not press Re-trust in the Swift app or Forget in
either app to get past it: each can delete the live seat.

**Known limit: a renamed app inside a shell command is not found.** The LaunchAgent check
reads the words in each agent file and looks at a program named by its full path. A copy
of either app under another name, started from inside a shell command (`/bin/sh -c ...`),
mentions neither name and passes. Look through your own agents for such a copy before
step 6.

## Golden fixtures

`tests/fixtures/golden/` holds sanitized outputs captured from the shipping Swift
binary's MCP server. Two caveats:

- Capture timestamps age; parity tests must shift fixture times relative to now
  (see `surface.rs`'s test harness) rather than comparing raw instants.
- The capture was taken with the machine's real roster visible to the store seed;
  every real email and nickname was rewritten to invented `seatN@example.com` rows
  before committing. Never commit real account data.

## Cutting a release

The Swift app uses `v0.1.x` tags. The Rust app starts at `v0.2.0`.
Pushes and pull requests build and test the Rust package. Only a manual run
on main uploads `Tower-rs.app.zip` and its checksum. GitHub keeps them for 14 days.
After they expire, start a new manual run. This works while the approved
commit is the newest on `main`. After that, a newer commit needs a new approval.
The workflow creates no release.

After approval, open [Release Tower-rs app](https://github.com/yonatangross/tower/actions/workflows/release-rust.yml)
and choose **Run workflow** on `main` with version `0.2.0`. Wait for that run to
succeed. Copy its numeric ID from the run URL into `RUN` below. Run these commands
from the repository root with the approved commit checked out.

```bash
(
set -eu
RUN=REPLACE_WITH_RUN_ID
VERSION=0.2.0
(cd rust && cargo test --workspace)
SHA="$(gh run view "$RUN" --repo yonatangross/tower \
  --json event,headBranch,headSha,conclusion,workflowName \
  --jq 'select(.workflowName == "Release Tower-rs app" and .event == "workflow_dispatch" and .headBranch == "main" and .conclusion == "success") | .headSha')"
if [ "$SHA" != "$(git rev-parse HEAD)" ]; then
  echo "Choose the successful manual Rust run for the checked-out commit." >&2
  exit 1
fi
OUTDIR="$(mktemp -d)"
gh run download "$RUN" --repo yonatangross/tower --name "tower-rs-app-$SHA" --dir "$OUTDIR"
(cd "$OUTDIR" && shasum -a 256 -c Tower-rs.app.zip.sha256) || {
  echo "Checksum failed. Do not attach the file. Start a new manual run." >&2
  exit 1
}
unzip -p "$OUTDIR/Tower-rs.app.zip" Tower-rs.app/Contents/Info.plist > "$OUTDIR/Info.plist"
APP_VERSION="$(plutil -extract CFBundleShortVersionString raw "$OUTDIR/Info.plist")"
if [ "$APP_VERSION" != "$VERSION" ]; then
  echo "The app is version $APP_VERSION. Start a new manual run for version $VERSION." >&2
  exit 1
fi
gh release create "v$VERSION" --repo yonatangross/tower --draft --target "$SHA" \
  --title "Tower $VERSION: the Rust app" --notes-file "docs/releases/v$VERSION.md" \
  "$OUTDIR/Tower-rs.app.zip" "$OUTDIR/Tower-rs.app.zip.sha256"
)
```

Publishing the draft creates the tag. Signing is ad hoc: no Developer ID identity or
signing secret exists, so the app is not notarized and macOS asks for "Open Anyway".
Locally, `rust/scripts/package-release.sh` then `rust/scripts/test-package.sh` do the
same build and check it.
