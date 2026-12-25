# AGENTS.md

Instructions for AI coding agents (Claude Code, Codex, Cursor and others) that install
Tower for a user or work in this repository.

Tower is a macOS menu bar app for Apple silicon that shows the usage limits of the
user's Claude Code, Codex, Cursor and OpenRouter accounts: what is used, what is left and
when it resets. The current app is written in Rust (`rust/`, bundle `Tower-rs.app`); the
same binary is a CLI (`tower-rs`) and a local stdio MCP server (`tower-rs mcp`). It is not
a hosted service: it runs on the user's Mac and sends nothing to its authors. Its only
network requests go to the providers' own usage APIs. The original Swift app (`Sources/`,
`Tower.app`, `tower`) is the legacy app: it has parts Rust lacks (see README, "Status").

## Install Tower for the user

When the user asks you to install Tower, run this first install block as a unit in Bash or zsh
without asking further questions. Never skip the checksum. On failure, stop and
report it. Do not register MCP or start Tower if the block failed.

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
tag="$(gh release list --repo yonatangross/tower --exclude-drafts --json tagName --jq '[.[] | select(.tagName | startswith("v0.1.") | not)][0].tagName // empty')"
if [ -z "$tag" ]; then
  echo "No Rust release is published yet. See the README to build from source." >&2
  exit 1
fi
gh release download "$tag" --repo yonatangross/tower --pattern 'Tower-rs.app.zip*'
if ! verified="$(shasum -a 256 -c Tower-rs.app.zip.sha256)" ||
   [ "$verified" != "Tower-rs.app.zip: OK" ]; then
  echo "The checksum did not verify Tower-rs.app.zip." >&2
  exit 1
fi
echo "Checksum OK"
ditto -x -k Tower-rs.app.zip "$work"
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
if ! printf '{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n' | "$cli" mcp | grep tower_status >/dev/null; then
  echo "MCP check failed. $app and $cli remain. Quit Tower and move both aside before retrying." >&2
  exit 1
fi
)
```

Then register the MCP server for the agent you are (one of these):

```bash
claude mcp add --scope user tower -- ~/.local/bin/tower-rs mcp  # Claude Code
```

```toml
# Codex: add to ~/.codex/config.toml (use the user's real home path)
[mcp_servers.tower]
command = "/Users/<user>/.local/bin/tower-rs"
args = ["mcp"]
```

```json
// Cursor: add to ~/.cursor/mcp.json (use the user's real home path)
{ "mcpServers": { "tower": { "command": "/Users/<user>/.local/bin/tower-rs", "args": ["mcp"] } } }
```

Last, start the app. It starts at login only if the user asks for it:
`~/.local/bin/tower-rs login-item on` (and `off`). Never write a LaunchAgent by hand.

```bash
open ~/Applications/Tower-rs.app
```

If macOS blocks the first launch ("Apple could not verify Tower-rs is free of malware"),
stop and tell the user to press **Open Anyway** in System Settings, Privacy & Security
(README, "First launch"). Never remove the quarantine flag or change Gatekeeper settings
yourself. Tower is not notarized, so this can happen once per install.

Requirements: macOS 14 or later on Apple silicon, and the `gh` CLI signed in
(`gh auth status`). On an Intel Mac, build from source (README) and see issue #34. Tell
the user to press **Re-trust** beside one paused account. **Re-trust all** in the footer
also imports remembered Swift seats and may prompt for each account. To install the
legacy Swift app instead, use the README section "Legacy Swift app".

## The one rule when working in this repo

**Never use the user's real accounts for tests, screenshots or demos.** Use the invented
store: `python3 scripts/demo-store.py <dir> --pi`, then run Tower with
`TOWER_DEMO=1 TOWER_SUPPORT_DIR=<dir>`. In demo mode Tower reads no Keychain item, no
network and none of the user's settings.

## Build and verify

```bash
cd rust
cargo test --workspace                         # CI runs it on every PR
cargo clippy --workspace -- -D warnings
cd ..
rust/scripts/package-release.sh                # builds dist/Tower-rs.app and its zip
rust/scripts/test-package.sh                   # smoke test of the packaged app
rust/scripts/panel-shot.sh                     # panel PNG from the invented demo store
```

Three `tower-keychain` prefs tests write to the real CFPreferences domain, so they fail in
a sandbox that denies it; run the suite unsandboxed before calling it red.

The legacy Swift app, if you touched `Sources/` or `scripts/`:

```bash
swift build && .build/debug/Tower selftest     # must end with "all passed"
swift test                                     # needs Xcode; CI runs it on every PR
/bin/bash scripts/test-install.sh
/bin/bash scripts/test-update.sh
scripts/build-app.sh                           # builds dist/Tower.app
```

## Conventions

- Rust stable for `rust/`, comments say why. The legacy Swift code uses the Swift 6
  toolchain in Swift 5 language mode with no third-party packages.
- Branch off `main` with a typed prefix (`feat/`, `fix/`, `docs/`, `chore/`);
  Conventional Commits for messages and PR titles, no emoji.
- A reading Tower could not take is shown as unknown, never as zero.
- Background reads never show the Keychain dialog; only the user's Re-trust may.
- Never commit a real email, token, key, account name or panel screenshot, and never
  third-party product icons.

## Where to learn more

- `README.md`: install, status and gaps, configuration, MCP tools.
- `rust/README.md`: the Rust workspace, parity state and how to cut a release.
- `docs/reference.md`: the manual of the legacy Swift app (freshness, retention, signing, CLI).
- `docs/mcp-surface.md`: every MCP tool, resource and prompt of the Swift surface.
- `docs/playbooks/`: setup, MCP, multi-account, troubleshooting, uninstall.
- `CONTRIBUTING.md` and `SECURITY.md`.
- Good first issues: https://github.com/yonatangross/tower/labels/good%20first%20issue
