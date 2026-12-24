# Setup playbook

From nothing to a panel that shows your accounts. About five minutes.

## 1. Install

Requirements: macOS 14 or later on Apple silicon. On an Intel Mac, build from
source (see the README, "Build from source").

```bash
gh release download --repo yonatangross/tower --pattern 'Tower.app.zip*'
shasum -a 256 -c Tower.app.zip.sha256
ditto -x -k Tower.app.zip ~/Applications
```

`shasum` must print `Tower.app.zip: OK`. Anything else, stop and delete the
download.

No `gh`? Download `Tower.app.zip` and `Tower.app.zip.sha256` from the
[latest release](https://github.com/yonatangross/tower/releases/latest) in a
browser and run the same two commands from the download folder.

Optional, for the CLI and the MCP server:

```bash
mkdir -p ~/.local/bin
ln -sf ~/Applications/Tower.app/Contents/MacOS/Tower ~/.local/bin/tower
tower selftest
```

## 2. First launch

Open `~/Applications/Tower.app`. Release builds are ad hoc signed, not
notarized, so macOS may block the first launch. If it does, see
[troubleshooting](troubleshooting.md#macos-blocks-the-first-launch).

Tower lives in the menu bar; there is no Dock icon. Click it to open the panel.
macOS asks once for permission to post notifications (Tower alerts at 80, 95
and 100 percent of a window).

Start at login: the checkbox in the panel, or `tower login-item on`.

## 3. Keychain trust

Tower reads the active Claude Code login through Apple’s `security` tool.
macOS can ask for permission, including during a refresh. Enter your Mac
password only in the system dialog. Tower never sees it.

With **Remember Claude seats** on, the Swift app saves each verified seat’s
access token and any available refresh token in a `Tower-seats-v2` Keychain
bundle. **Re-trust** may prompt for access after a build change. **Forget**
deletes saved seats. Turning off **Remember Claude seats** also stops the
Swift app from saving new ones.

The Rust app uses individual `Tower-seat-*` items and has no Remember switch.
Its Forget operation leaves Swift bundles intact. See [Security](../../SECURITY.md)
for details on renewal and deletion.

## 4. Add your accounts

Tower can only read a Claude Code account it has seen you signed into. Add each
one once:

1. In Claude Code, run `/login` and sign into the account.
2. Open the Tower panel (opening it refreshes).
3. Repeat for the next account.

Claude Code renews the active login. Tower can renew a remembered seat
when it has a refresh token and can verify that a different account is
active. If the row says **needs login**, sign in to that account again.

Optional: list accounts before you have signed into them, so they show as empty
slots, and give them short names:

```bash
cd ~/Library/Application\ Support/Tower
echo '["work@example.com", "side@example.com"]' > known-accounts.json
echo '{"work@example.com": "work", "side@example.com": "side"}' > nicknames.json
```

Tower reads the local Codex sign-in. For Cursor, choose **Connect Cursor**
in Tower to create a separate sign-in. See the [multi-account playbook](multi-account.md).

## 5. Check it

```bash
tower status
```

You should see every account you signed into, with its 5 hour and weekly
windows. Next: [let your agents ask Tower](mcp.md).
