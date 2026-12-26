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

- **MCP:** 12 of the 22 tools in the Swift surface, 1 of 4 resources, no
  prompts. Missing: `tower_config_get`, `tower_config_set`, `tower_coverage`,
  `tower_lanes`, `tower_openrouter_history`, `tower_panelshot`, `tower_rotate`
  (use `tower-rs rotate`), `tower_seats`, `tower_selftest`, `tower_sessions`.
- **Lanes and sessions:** Devin and Antigravity quota is read; there are no readers
  for Muse, the Cursor CLI and Pi, and no live Claude Code sessions list.
- **App behavior:** no threshold notifications or self-updater, no
  OpenRouter balance history, and a seat you sign into for the first time is not
  remembered (the ones the Swift app remembers are copied once, on Re-trust all, and
  renewed only after `tower-rs switch-final`).

The full list, checked against `main`, is in [rust/README.md](rust/README.md).
The invariants (unknown is never zero, a reading is live for 15 minutes, 95
percent used is capped) are ported from Swift and pinned by tests.

**Shortcuts.** `cmd+.` opens and closes the panel from any app, `Esc` closes it, and
so does a click outside it. No permission prompt. `cmd+.` is also the macOS
"cancel" key, and Tower takes it over while it runs.

## Quick start

**The Rust release is coming.** The latest download is the older Swift app.
For the weekly panel, [build from source](#build-from-source) on macOS 14 or later.

## Install with your agent

Once the Rust release is available, paste this into Claude Code, Codex or Cursor.
The agent runs the steps in
[AGENTS.md](AGENTS.md#install-tower-for-the-user) without asking you anything, and
stops if a check fails:

```text
Install Tower from github.com/yonatangross/tower: follow AGENTS.md, section
"Install Tower for the user". Verify the checksum, link ~/.local/bin/tower-rs,
run the MCP check from that section, register the server only if it passes, and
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
Swift app. To install Rust Tower, follow [Install](#install). After installation,
use `Tower-rs.app` and `tower-rs` for features the two apps share.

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

See [Build from source](#build-from-source) for current installation instructions.
Remove Tower with the [uninstall playbook](docs/playbooks/uninstall.md).

### First launch: "Open Anyway"

Tower is not notarized by Apple (release builds are ad hoc signed, and no Developer
ID identity exists), so when the zip came through a browser, macOS blocks the first
launch with "Apple could not verify Tower-rs is free of malware". This happens once
per install. For a download, look for `Checksum OK` before you continue.
A checksum tells you the file is intact. It cannot tell you who made it,
because the archive and checksum come from the same place. Only continue
if you trust the source.

1. Open Tower once (double-click `~/Applications/Tower-rs.app`) and press **Done**
   on the warning.
2. Open **System Settings**, then **Privacy & Security**.
3. Scroll down to Security. Next to "Tower-rs was blocked to protect your Mac",
   press **Open Anyway**.
4. Press **Open Anyway** again in the dialog and enter your login password if
   macOS asks.

For more help, see [troubleshooting](docs/playbooks/troubleshooting.md#macos-blocks-the-first-launch).

### Keychain prompts

To restore access to one remembered Claude account, click **Re-trust** beside
its name. Tower checks only that saved item. macOS may ask once for your
login keychain password. Tower never sees your password. If access sticks,
the next regular check updates usage. Otherwise the account stays paused.

**Re-trust all** in the footer and `tower-rs retrust` in an interactive terminal
retry all saved accounts and can import logins from the Swift app. macOS may
ask once per account after a build change. MCP cannot start either action.

The first read of the active Claude Code login may also prompt through macOS
security. A refusal or 15 seconds without an answer pauses that item until
its modification date changes or you choose **Re-trust all**. The legacy
Swift app can ask again on each refresh.

## Build from source

You need Rust and the Xcode Command Line Tools. These steps are for a first
install. If Tower is already installed, read [Keychain prompts](#keychain-prompts)
and quit Tower before moving the old app and CLI link aside. Keep them until
the new copy works. Run this block in Bash or zsh. It builds in a temporary checkout
and removes that checkout on exit.

```bash
(
set -euo pipefail
app="$HOME/Applications/Tower-rs.app"
cli="$HOME/.local/bin/tower-rs"
check_destinations() {
  for target in "$app" "$cli"; do
    if [ -e "$target" ] || [ -L "$target" ]; then
      echo "Quit Tower, move $target aside yourself, then start again." >&2
      exit 1
    fi
  done
}
check_destinations
mkdir -p "$HOME/Applications" "$HOME/.local/bin"
work="$(mktemp -d "$HOME/Applications/.tower-first.XXXXXX")"
trap 'rm -rf "$work"' EXIT
trap 'echo "Install interrupted. Check $app and $cli before retrying." >&2; exit 1' HUP INT TERM
cd "$work"
git clone https://github.com/yonatangross/tower.git source
source/rust/scripts/build-app-rs.sh --build "$work"
bundle="$work/Tower-rs.app"
exe="$bundle/Contents/MacOS/tower-rs"
if [ -L "$bundle" ] || [ ! -f "$exe" ] || [ ! -x "$exe" ] || [ -L "$exe" ] ||
   [ "$(plutil -extract CFBundleIdentifier raw "$bundle/Contents/Info.plist")" != ai.yonyon.tower.rs ]; then
  echo "The staged app is incomplete or has the wrong identifier." >&2
  exit 1
fi
codesign --verify --deep --strict "$bundle"
check_destinations
mv -n "$bundle" "$HOME/Applications/"
if [ -e "$bundle" ]; then
  echo "The destination changed. Check $app before trying again." >&2
  exit 1
fi
if ! ln -s "$app/Contents/MacOS/tower-rs" "$cli"; then
  echo "Installed $app but could not create $cli. Quit Tower, move $app aside, check $cli and retry." >&2
  exit 1
fi
if ! "$cli" status; then
  echo "Status check failed. $app and $cli remain. Quit Tower and move both aside before retrying." >&2
  exit 1
fi
)
```

The build scripts check the installed copy in `~/Applications` and the selected
output bundle. They cannot check a copy you moved aside and do not search
`/Applications`. If the previous copy used Tower Dev, build from a normal
Terminal window with access to that signing key.
Replacing that signature with an ad hoc signature can make saved accounts ask
for sign-in again. Use `rust/scripts/package-release.sh` for public release archives.

For a quick check without the app bundle: `cd rust && cargo test --workspace`.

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
| `tower_resets`, `tower_freshness`, `tower_alerts` | window times and free reset warnings, reading age, threshold state |
| `tower_refresh`, `tower_renew`, `tower_forget_seats`, `tower_alert_ack` | writes, each refused with a named code when a precondition fails |

### Free resets

Expand **Free resets** in the Rust panel to see each account's last count,
source, reading time and known ends. Tower never uses a reset or sends a reminder.
Codex supplies an available count and may include a shorter list of credits.
Tower keeps the first 100 details. A missing count says “cannot be seen”.
An explicit null expiry means “does not expire”. Missing or invalid dates say
“end not known”. Neither case produces a timed warning. Unknown provider
kinds or states are shown as unknown and cannot generate warnings.

Claude entries come from an optional private `manual-resets.json` in Tower's
support folder. Use an owner-only regular file (mode `0600`) and include the
time zone on both timestamps. This invented example shows one entry.

```json
[
  {
    "nickname": "garden",
    "kind": "full",
    "count": 2,
    "expires": "2027-02-10T17:00:00+02:00",
    "source": "Usage screen",
    "enteredAt": "2027-02-09T12:00:00Z"
  }
]
```

Use `full`, `weekly` or `session` for a known manual kind. Manual entries
remain separate from provider readings. A missing file adds no entries.
A file with an unrecognized kind, invalid data or shared permissions shows
one error and no manual counts. During normal Claude refreshes, Tower records only unknown
top-level field names in its local `claude-usage-fields.json` diagnostic.

The read-only `tower_resets` result adds `freeResets.rows` and
`freeResets.warnings`. Times in this section are Unix seconds. The current
warning band begins 48, 24 or 3 hours before expiry. Other programs can
read the warnings, remember each `id` and update its `count` for credits
sharing an end. Use distinct nicknames within a provider. Renaming an
account changes its warning IDs. Older bands are skipped. The result includes
the age of each reading. A reset last seen available before expiry may say
“ended, last seen unused” for up to one day with `uncertain: true`. A new
reading after expiry clears that message.

The Codex count, kinds, states and ends are stored in `accounts.json` and its
quota cache mirror, available through `tower://quota-cache`. The manual file
and Claude diagnostic stay separate.

### Example call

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

For a first install, run this block in Bash or zsh from a Tower source checkout.
The Swift installer checks the download and staged app before launching it.

```bash
(
set -eu
app="$HOME/Applications/Tower.app"
cli="$HOME/.local/bin/tower"
for target in "$app" "$cli"; do
  if [ -e "$target" ] || [ -L "$target" ]; then
    echo "Quit Tower, move $target aside yourself, then start again." >&2
    exit 1
  fi
done
mkdir -p "$HOME/.local/bin"
scripts/install.sh --from-release v0.1.4
if ! ln -s "$app/Contents/MacOS/Tower" "$cli"; then
  echo "Installed $app but could not create $cli. Quit Tower, move $app aside, check $cli and retry." >&2
  exit 1
fi
)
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
