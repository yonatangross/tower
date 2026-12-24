# Tower

A macOS menu bar app with one panel for your coding tools: Claude Code, Codex and
Cursor. It shows what you have used, what is left and when it resets, and says in
one line whether to stay on this account or switch. Your agent reads the same
numbers over MCP, and Tower runs only on your Mac. Tower is written in Rust.

The weekly panel shows one lane per Claude account. Generate a preview with
invented data using `rust/scripts/panel-shot.sh`.

## Status: Rust is the app we run, with gaps

The Rust app is the one we use every day. It is not at full parity with the
original Swift app, so the Swift app stays available as the
[legacy app](#legacy-swift-app). What Rust does not do yet:

- **MCP:** 13 of the 23 tools in the Swift surface, 1 of 4 resources, no
  prompts. Missing: `tower_config_get`, `tower_config_set`, `tower_coverage`,
  `tower_lanes`, `tower_openrouter_history`, `tower_panelshot`, `tower_rotate`
  (use `tower-rs rotate`), `tower_seats`, `tower_selftest`, `tower_sessions`.
- **Lanes and sessions:** Devin and Antigravity quota is read; there are no readers
  for Muse, the Cursor CLI and Pi, and no live Claude Code sessions list.
- **App behavior:** no threshold notifications or self-updater, no
  OpenRouter balance history, and a seat you sign into for the first time is not
  remembered (the ones the Swift app remembers are copied once, on Re-trust, and
  renewed only after `tower-rs switch-final`).

The full list, checked against `main`, is in [rust/README.md](rust/README.md).
The invariants (unknown is never zero, a reading is live for 15 minutes, 95
percent used is capped) are ported from Swift and pinned by tests.

**Shortcuts.** `cmd+.` opens and closes the panel from any app, `Esc` closes it, and
so does a click outside it. No permission prompt. `cmd+.` is also the macOS
"cancel" key, and Tower takes it over while it runs.

## Quick start

macOS 14 or later, Apple silicon:

```bash
gh release download v0.2.0 --repo yonatangross/tower --pattern 'Tower-rs.app.zip*'
shasum -a 256 -c Tower-rs.app.zip.sha256 && ditto -x -k Tower-rs.app.zip ~/Applications
mkdir -p ~/.local/bin && ln -sf ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs ~/.local/bin/tower-rs
open ~/Applications/Tower-rs.app
```

Then sign into each Claude Code account once with `/login`, and press **re-trust**
in the panel once so macOS can ask for your remembered seats. For Cursor, press
**connect** on its row; Tower keeps its own Cursor sign-in. Blocked on first
launch? See [First launch](#first-launch-open-anyway). On an Intel Mac, or before
the release is published, [build from source](#build-from-source).

## Install with your agent

Paste this into Claude Code, Codex or Cursor. The agent runs the steps in
[AGENTS.md](AGENTS.md#install-tower-for-the-user) without asking you anything, and
stops if a check fails:

```text
Install Tower from github.com/yonatangross/tower: follow AGENTS.md, section
"Install Tower for the user". Verify the checksum, link ~/.local/bin/tower-rs,
register the MCP server for this agent, run the MCP check from that section, and
tell me what you did. Do not open System Settings for me; tell me if macOS blocks
the first launch.
```

Register the MCP server by hand, if you prefer:

| Agent | How |
| --- | --- |
| Claude Code | `claude mcp add --scope user tower -- ~/.local/bin/tower-rs mcp` |
| Codex | `~/.codex/config.toml`: `[mcp_servers.tower]`, `command = "/Users/<you>/.local/bin/tower-rs"`, `args = ["mcp"]` |
| Cursor | `~/.cursor/mcp.json`: `{"mcpServers": {"tower": {"command": "/Users/<you>/.local/bin/tower-rs", "args": ["mcp"]}}}` |

## Playbooks

| Playbook | For |
| --- | --- |
| [Setup](docs/playbooks/setup.md) | install, first run, Keychain trust, adding accounts |
| [Multi-account](docs/playbooks/multi-account.md) | several Claude Code seats, Codex, Cursor |
| [MCP](docs/playbooks/mcp.md) | let Claude Code, Codex or Cursor read your usage |
| [Troubleshooting](docs/playbooks/troubleshooting.md) | Gatekeeper, Intel Macs, build errors, odd rows |
| [Uninstall](docs/playbooks/uninstall.md) | remove the app and everything it stored |

**Note.** The playbooks and [docs/reference.md](docs/reference.md) were written for the
Swift app. Read `Tower.app` as `Tower-rs.app` and `tower` as `tower-rs`; a step
that names a feature from the gap list above does not apply to the Rust app yet.

## What it does

- **Current account.** Tower shows how much is left and when it last checked.
  A reading over 15 minutes old is marked stale. Missing usage stays unknown.
- **The week.** Diamonds mark weekly resets. Stripes show a forecast based on
  recent readings. When another account can help, the chart names the next
  change. With too little data, Tower leaves out the forecast.
- **Changing accounts.** Use and Sign in again copy a Claude login command.
  Paste it in Terminal and press Enter to start sign-in. Completing it changes
  the active login for this Mac. Tower waits for a verified reading before
  marking the new account active.
- **Other tools.** Codex, Cursor and the OpenRouter balance appear below the chart.
- **MCP server.** `tower-rs mcp` answers the same questions over the Model Context
  Protocol, so any agent can read the same numbers.
- **CLI.** `tower-rs status`, `refresh`, `rotate`, `retrust`, `mcp`, `ui`.

It reads the same numbers Claude Code's `/usage` screen shows, through an
**undocumented** endpoint that can change with any Claude Code release.

## Before you use it

- Tower reads the Claude Code credential from your login Keychain. It keeps each
  signed-in seat's token in its own Keychain item, so it can read that seat after
  you switch away, and it renews a retained seat from its refresh token. It never
  renews the account you are signed into: that would rotate the token under your
  live Claude Code session. A seat that cannot renew reads "needs login" until you
  sign into it again. **Forget** deletes those items.
- Check that using several subscriptions this way fits your provider's terms.
  Tower does not decide that for you.
- Nothing leaves your Mac except requests to the providers' own APIs.

## Install

Requirements: macOS 14 or later on Apple silicon. The release zip is an arm64
build; on an Intel Mac, build from source. The commands are in
[Quick start](#quick-start). Remove Tower with the [uninstall playbook](docs/playbooks/uninstall.md).

### First launch: "Open Anyway"

Tower is not notarized by Apple (release builds are ad hoc signed, and no Developer
ID identity exists), so when the zip came through a browser, macOS blocks the first
launch with "Apple could not verify Tower-rs is free of malware". This happens once
per install. Check the checksum first (the `shasum` line prints `OK`), then:

1. Open Tower once (double-click `~/Applications/Tower-rs.app`) and press **Done**
   on the warning.
2. Open **System Settings**, then **Privacy & Security**.
3. Scroll down to Security. Next to "Tower-rs was blocked to protect your Mac",
   press **Open Anyway**.
4. Press **Open Anyway** again in the dialog and enter your login password if
   macOS asks.

The Terminal alternative is in
[troubleshooting](docs/playbooks/troubleshooting.md#macos-blocks-the-first-launch).

### Keychain prompts

Tower shows the macOS Keychain dialog only when you press **re-trust** in the
panel, or run `tower-rs retrust`. Launches, background refreshes, `tower-rs status`
and `tower-rs mcp` never show it. The dialog is macOS's own and may ask for your
login keychain password; Tower never sees that password. Seat items are readable
only by the build that wrote them, so a new build, and the Swift app next to the
Rust one, each need one re-trust. The Rust app writes each seat back as it reads
it, so one **Allow** per seat lasts until the next build. If the panel still names
a seat afterwards, an unsigned build made that item: choose **Always Allow** for it.

| Situation | Keychain prompts |
| --- | --- |
| Fresh install | 0 |
| A new release (each release is a new ad hoc signature) | 1, when you press re-trust |
| Background refresh, CLI, MCP | 0, always |

## Build from source

Requirements: a Rust toolchain (`rustup`) and the Xcode Command Line Tools.

```bash
git clone https://github.com/yonatangross/tower.git
cd tower
rust/scripts/package-release.sh      # builds dist/Tower-rs.app and dist/Tower-rs.app.zip
cp -R dist/Tower-rs.app ~/Applications/
mkdir -p ~/.local/bin && ln -sf ~/Applications/Tower-rs.app/Contents/MacOS/tower-rs ~/.local/bin/tower-rs
tower-rs status
```

For a quick check without the app bundle: `cd rust && cargo test --workspace`.
Your own build is a new ad hoc signature, so press **re-trust** once.

## MCP

`tower-rs mcp` is a stdio MCP server in the same binary. It runs locally on your
Mac, started by your agent as a child process; it opens no network port and sends
nothing to Tower's author or anyone else. Register it with your agent, for example
in a project `.mcp.json`:

```json
{
  "mcpServers": {
    "tower": { "command": "${HOME}/.local/bin/tower-rs", "args": ["mcp"] }
  }
}
```

Check it: `printf '{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n' | tower-rs mcp`
must print a list that contains `tower_status`. Codex and Cursor configs and example
agent prompts are in the [MCP playbook](docs/playbooks/mcp.md).

| Tools | What they answer |
| --- | --- |
| `tower_advice`, `tower_room` | advice on the active seat, what is left per seat |
| `tower_status`, `tower_accounts`, `tower_account` | every account, or one, with its usage windows |
| `tower_resets`, `tower_freshness`, `tower_alerts` | reset times, how fresh each reading is, threshold state |
| `tower_refresh`, `tower_retrust`, `tower_renew`, `tower_forget_seats`, `tower_alert_ack` | writes, each refused with a named code when a precondition fails |

Example call (`tools/call`, `tower_advice`, no arguments) and its structured
result, from the invented demo store:

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tower_advice","arguments":{}}}
```

```json
{
  "kind": "stay",
  "command": null,
  "detail": { "nick": "side", "next": "work", "pct": 12.0 },
  "generatedAt": 819119071.424494
}
```

The Swift surface, with every field, is [docs/mcp-surface.md](docs/mcp-surface.md).
The Rust tools are ported from it. A test checks that `tower_accounts` carries every
field of the Swift answer; the other tools differ in places, so read a Rust result
rather than assuming a field.

## Tip: signing into another seat

Using another seat means signing Claude Code into that account. Add a passkey to
each account you use (in the account's security settings) and keep one browser
profile per account. A login is then `/login`, pick the profile, confirm the
passkey. `tower-rs rotate` names the seat to sign into next and, when it knows it,
the browser profile.

## Configuration

Everything is optional. Tower works with no configuration once you have signed
into Claude Code at least once. The Rust app reads the same support directory as
the Swift app, `~/Library/Application Support/Tower`.

| What | How |
| --- | --- |
| Accounts to show before first sign-in | `known-accounts.json` in that directory, a JSON array of emails |
| OpenRouter balance | `OPENROUTER_API_KEY` in the environment, or a key command (below) |
| Decision-model credits (TypeSafe's Jev, Cloudflare's Clef) | the **enter** button on the credits row; neither publishes a balance API |

`ai.yonyon.tower` in the command below is Tower's preferences domain (the
publisher is yonyon.ai). It is not an account, an email or a web address, and
nothing is sent to it.

OpenRouter key from a password manager: Tower runs the command you give it on
every refresh, without a shell, and never stores the key. The command must print
the key without asking anything. This pair keeps the key in your macOS Keychain
without a dialog, because the item is created by the same `security` tool that
later reads it:

```bash
# Once: store the key. With -w last, security asks for the key instead of taking
# it on the command line, so it never lands in your shell history.
security add-generic-password -U -a "$USER" -s OpenRouter -w
# Tell Tower how to read it; this runs on every refresh.
defaults write ai.yonyon.tower openRouterKeyCommand -array \
  /usr/bin/security find-generic-password -a "$USER" -s OpenRouter -w
```

## Legacy Swift app

The Swift app (`Sources/`, `Package.swift`) is the first Tower. It still has what
Rust lacks (the other agent lanes, sessions, notifications, hotkey, the full
23 tool MCP surface and `tower panelshot`). Its last release is
[v0.1.4](https://github.com/yonatangross/tower/releases/tag/v0.1.4).

```bash
gh release download v0.1.4 --repo yonatangross/tower --pattern 'Tower.app.zip*'
shasum -a 256 -c Tower.app.zip.sha256 && ditto -x -k Tower.app.zip ~/Applications
mkdir -p ~/.local/bin && ln -sf ~/Applications/Tower.app/Contents/MacOS/Tower ~/.local/bin/tower
```

Build it with `scripts/build-app.sh` (Xcode 16 or later, or the Command Line Tools)
and check it with `swift build && .build/debug/Tower selftest`. Its manual is
[docs/reference.md](docs/reference.md), and its MCP server is `tower mcp`. The two
apps can run side by side (`Tower.app` is `ai.yonyon.tower`, `Tower-rs.app` is
`ai.yonyon.tower.rs`); run only one at a time against the same store while you
dogfood.

## Contributing and security

- Start with an issue labelled
  [good first issue](https://github.com/yonatangross/tower/labels/good%20first%20issue).
- Build and check the Rust app: `cd rust && cargo test --workspace && cargo clippy --workspace -- -D warnings`.
  Use the invented demo store (`python3 scripts/demo-store.py <dir> --pi`,
  `TOWER_DEMO=1 TOWER_SUPPORT_DIR=<dir>`), never your real accounts, for tests and
  screenshots. `rust/scripts/panel-shot.sh` renders the panel from it.
- Rules and review: [CONTRIBUTING.md](CONTRIBUTING.md). Security reports:
  [SECURITY.md](SECURITY.md). Agents: [AGENTS.md](AGENTS.md).
- Platforms beyond Apple silicon: [roadmap #34](https://github.com/yonatangross/tower/issues/34).

## License

[MIT](LICENSE).
