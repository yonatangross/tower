# Tower reference

The detailed manual. Start with the [README](../README.md); task-shaped guides
are in [playbooks/](playbooks/).

> Ships as `Tower.app`. It covers Claude Code accounts, Codex, Cursor, and the
> OpenRouter balance, so it is not Claude-specific.

macOS menubar app that answers three questions before you start work: **what has each
account used, what is left, and when does it reset?**

It reads **real** Claude Code usage limits across all your accounts and carries the rest
of the picture alongside them:
Codex tier, Cursor model-pool usage, OpenRouter balance and spend trend, live agent sessions per
repo, and threshold alerts. Hence "Tower", not "Limits": it is air-traffic control
for the fleet, not a gauge.

Not an estimator. It reads the same authoritative numbers Claude Code's own `/usage`
screen renders.

```
📊 TOWER                                               21:32
──────────────────────────────────────────────────────────────
▶ side max     🟢
    5h   ██░░░░░░░░░░ 14%  resets Jul 25 02:10
    7d   ░░░░░░░░░░░░ 3%   resets Jul 29 21:00
    Fable░░░░░░░░░░░░ 2%   resets Jul 29 20:59
  work   max     🟠
    5h   ░░░░░░░░░░░░ 0%   reset ✓
    7d   ████████░░░░ 68%  resets Jul 27 09:00
    snapshot 4h ago
──────────────────────────────────────────────────────────────
✅ Most headroom: side at 14% used
```

Other providers get their own section, with only the windows they actually publish:

```
CURSOR  (1 available)
  work   pro     🟢
    month ░░░░░░░░░░░░ 4%    resets Sep 1 03:00
    credits $0.76 of $20 used
```

## Install

Tagged releases (`v*`) are the supported install. The README's quick start and
the [setup playbook](playbooks/setup.md) cover the plain zip. From a clone,
`install.sh` does the same download, checksum check and install, and also
handles start at login and an upgrade from a build before v0.1:

```bash
./scripts/install.sh --from-release v0.1.4
ln -sf ~/Applications/Tower.app/Contents/MacOS/Tower ~/.local/bin/tower
tower login-item on
```

Prerequisites: the `gh` CLI, authenticated (`gh auth status`).

Every push to `main` also builds a `tower-app-<sha>` workflow artifact, for
testing an unreleased change: `./scripts/install.sh --from-artifact` takes the
newest successful `Release Tower app` run on `main`. Both options verify the
archive's SHA-256 against the checksum shipped alongside it before unpacking; a
checksum mismatch or a malformed manifest fails the install rather than
installing an unverified bundle.

Installing to `~/Applications` (the default) rather than running from `dist/`
matters: the login item registers against the bundle's path, and `build-app.sh`
starts with `rm -rf dist/`.

Rollback: install an older tag with `--from-release <tag>`. For an untagged
build, download that run's `tower-app-<sha>` artifact by hand and apply the same
checksum check before unpacking:

```bash
gh run download <run-id> --repo yonatangross/tower --name tower-app-<sha> --dir /tmp/tower-old
cd /tmp/tower-old && shasum -a 256 -c Tower.app.zip.sha256
```

If you already have a local build, `./scripts/build-app.sh` followed by a bare
`./scripts/install.sh` (no flags) installs `dist/Tower.app` directly.

### Upgrading from a build before v0.1

Only private builds predate v0.1. They installed as `ai.yonatan-hq.claude-limits`
with the executable `HQClaudeLimits`; v0.1 is `ai.yonyon.tower` with the executable
`Tower`. On its first launch Tower moves `~/Library/Application Support/HQClaudeLimits/`
into `~/Library/Application Support/Tower/` and copies your settings to the new id,
never overwriting anything the new install already has. `scripts/install.sh` also
stops the old process, moves start-at-login to the new id when it was on, and repoints
a `~/.local/bin/tower` link that named the old executable.

What macOS ties to the old id and asks for once more:

- **Keychain.** The first Re-trust after the upgrade asks **Always Allow** once per
  remembered seat (macOS gives each old item its own access list). After that it is
  one prompt per Re-trust, as for any release (README, "Keychain prompts").
- **Privacy prompts.** Any permission macOS granted the old build (for example access
  to another app's data) is asked for again the first time Tower needs it.
- **Start at login**, if you installed by unzipping rather than with
  `scripts/install.sh`: run `tower login-item on` once.

## Updating after a merge

Nothing installs on its own when a PR merges: `release-app.yml` builds a fresh
`tower-app-<sha>` artifact on every push to `main`, but the copy in
`~/Applications` keeps running whatever was installed last. Pull the newest
build with:

```bash
./scripts/update.sh
```

It finds the newest successful `Release Tower app` run on `main`, then
delegates the download, SHA-256 verification, install and relaunch to
`install.sh`. It prints the old and new build sha, and skips the reinstall
when the installed build already matches the newest artifact (relaunching the
app anyway if it is not running). The checksum verifies integrity, not
provenance: the archive and its checksum ship inside the same artifact, so
trust rests on who can write artifacts to this repo.

The build sha is `CFBundleVersion` inside the bundle's `Info.plist`, stamped
from the short git sha at build time (with a `-dirty` suffix for uncommitted
changes). Builds from before stamping existed still read `1`. Check what is
installed with:

```bash
/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' ~/Applications/Tower.app/Contents/Info.plist
```

## CLI

The same binary answers without the GUI. Symlink it once:

```bash
ln -sf ~/Applications/Tower.app/Contents/MacOS/Tower ~/.local/bin/tower
```

| Command | Does |
|---|---|
| `tower status` | Print the table for every known account, grouped by provider |
| `tower selftest` | Pure-logic checks, no network, no GUI |
| `tower login-item [on\|off]` | Read or set start-at-login |
| `tower rotate` | Advisory manual login plan: which Claude seat to sign into next, through which Chrome profile |
| `tower panelshot [out.png] [light] [expand]` | Render the real panel offscreen from persisted data, no credential read. `TOWER_PANELSHOT_SCALE` (a whole number 1 to 4) renders at that many pixels per point, for example 3 for video frames; any other value exits 2. Unset keeps the screen's own scale. `tower_panelshot` over MCP never passes it on. |
| `tower mcp` | Stdio MCP server over the same store and Keychain, for any lane that can speak MCP (see below) |
| `tower mcp --self-test` | List the tools and read one account, an MCP preflight; exits non zero on a broken server |

## MCP

`tower mcp` is the same binary answering over the Model Context Protocol on
stdin and stdout, so a cursor, codex, pi or Claude lane gets Tower's real
numbers rather than a copy of the cache. Register it in your agent's MCP
config as `${HOME}/.local/bin/tower mcp` (after installing, since the installed
app has to carry the verb).

Twenty tools carry every read Tower does (`tower_status`, `tower_room`,
`tower_advice`, `tower_alerts`, `tower_seats`, `tower_resets`, `tower_lanes`,
`tower_sessions`, `tower_panelshot` as an image, and the rest) and every write
the panel or the CLI performs (`tower_refresh`,
`tower_forget_seats`, `tower_config_set`, `tower_alert_ack`). Every tool
returns `structuredContent` under a published `outputSchema`, every write is
annotated (`readOnlyHint`, `destructiveHint`, `idempotentHint`,
`openWorldHint`) and is refused with a named code when one of Tower's own
preconditions fails (`NoResetTime`, `NotPollable`, `NotCaptured`).
The quota cache is a subscribable resource (`tower://quota-cache`), each
account is a resource (`tower://accounts/{id}`), and three prompts ask the
questions a multi-agent setup asks ("pick an account for a lane of class X",
"is there room for a long job", "rotation brief").

The server speaks the current spec revision, `2026-07-28` (stateless,
`server/discover`, `subscriptions/listen`), and the legacy `initialize`
handshake for `2025-11-25` and earlier, which is what Claude Code 2.1.278
sends. Reads never touch the Keychain; `tower_seats` and `tower_refresh`
read it the way `tower status` does. The full enumeration, with a
`file:line` per capability and the reason for each one left unmapped, is
[`docs/mcp-surface.md`](docs/mcp-surface.md).

## Alerts

Crossing a window's first warning level, then 95% and 100%, posts a native
notification, at most once per level per window. The first level is set per window in
Settings ▸ Alerts: 5h 80%, 7d 90% and Fable 90% by default (`alerts.warn.5h`,
`alerts.warn.7d`, `alerts.warn.fable`, 50 to 94). Notifications can be turned off there
(`alerts.notify`). Bookkeeping is keyed by the window's `resets_at`, so a new window
starts silent on its own and stale keys self-prune. macOS asks for notification
permission on first launch while notifications are on.

## How it works

| Step | Detail |
|---|---|
| Credential | Reads the active login via `/usr/bin/security find-generic-password -s "Claude Code-credentials"`. Shelling out to Apple-signed `security` avoids a Keychain prompt on every rebuild. |
| Usage | `GET https://api.anthropic.com/api/oauth/usage` with `Authorization: Bearer <accessToken>`. |
| Identity | `GET /api/oauth/profile` for the account email, cached per access token since that binding never changes. |
| Storage | `~/Library/Application Support/Tower/accounts.json`, guarded by a cross-process advisory lock (`flock`). The GUI app and `tower status` are separate processes doing read-modify-write on the same file. Before v0.1 the directory was `HQClaudeLimits`; the first launch of v0.1 moves its entries here (Install, "Upgrading from a build before v0.1"). |
| Window states on disk | `accounts.json` and its mirror `~/.claude/quota-cache.json` carry three states per window. A missing pct key means not measured. A pct with no flag is a capture. A pct of 0 with `fiveHourReset: true`, `weeklyReset: true`, or `reset: true` on a scoped limit is derived: that window's `resetsAt` passed after the capture, so Tower zeroed it. The flag is written only in that case and is recomputed on every save, so a new capture clears it. |
| Lane rows on disk | Muse, Devin and Antigravity have rows in `accounts.json` and the mirror, keys `muse:muse@local`, `devin:devin@local`, `agy:agy@local`. They are never ranked (`isRankable` is false). Percentages are percent USED. `fiveHourPct` is the lane's SHORT window (Devin: a day, Muse: "window"), `weeklyPct` the weekly one, each with its own `...ResetsAt`; the names are in `scoped` labels. `capturedAt` is when the tool observed the numbers (Devin's cache fetch time, Muse's `asOfMs`), `readAt` is when Tower looked, `source` is `live` (`muse usage --json`, one bounded call per refresh) or `cache` (Devin's own `user_status` cache). A lane row exists ONLY when it has a real `capturedAt` and a valid percent: platform validates the whole mirror at once and requires `capturedAt` on every row, so one row without it would turn every account unknown. A lane Tower cannot read (not logged in, no cache, nothing exposed) has NO row, and a row it had before is removed so an older capture cannot outlive a failed read; its reason stays in `tower_lanes` over MCP. Antigravity exposes nothing readable, so it has no row today. |
| Pi lane | Read from Pi's own directory, `~/.pi/agent` (override with `TOWER_PI_DIR`, which tests and demos use so the real directory is never read). `settings.json` gives `defaultProvider` and `defaultModel`. Spend is summed from `sessions/<project>/<session>.jsonl`: assistant `message` entries, `message.usage.cost.total` in USD, placed in time by the entry's ISO `timestamp` (the message's epoch ms `timestamp` is the fallback), each entry id counted once across files so a forked session's copied history is not double counted. Bounded: only files modified this calendar month (local time), at most 2000 of them, at most the last 64 MB of each, streamed line by line; a partial read marks the sums as a floor ("at least"). `auth.json` holds Pi's secrets and is never opened. When the provider is `openrouter`, the row shows Pi's month spend as a percent of the OpenRouter credit Tower already reads (lifetime top-ups) and the dollars left on the key; otherwise, or when the balance is unreadable, it shows spend only with the reason. No `~/.pi/agent` directory hides the row. Pi has no row in `accounts.json` or the mirror: money is not a quota. |
| Claude seat retention | On by default. After verifying a login, the Swift app saves its access token and any available refresh token in a Tower-owned Keychain bundle. Turn off **Remember Claude seats** to delete saved seats and stop saving new ones. **Forget** deletes saved seats and leaves the setting unchanged. The panel, `tower status` and `tower mcp` share the app’s settings domain. |
| Text size | The panel footer's **Text size** picker (S 100 %, M 115 %, L 130 %, XL 150 %) scales every font and text column; a fresh install starts at M. When the boards outgrow the screen they scroll under a fixed header and footer. `TOWER_TEXT_SIZE` (s, m, l or xl) overrides it for one run, which is how `panelshot` renders a given size (#121). |
| Cursor | Tower's own sign-in: a one-time **Connect Cursor** on the row opens `cursor.com/loginDeepControl` with a PKCE challenge, Tower polls `api2.cursor.sh/auth/poll` for the token pair and keeps it in its own Keychain item (`ai.yonyon.tower.cursor-signin`), renewed at `api2.cursor.sh/oauth/token` about a week before the JWT expires. The two monthly model pools come from `DashboardService/GetCurrentPeriodUsage` with that token. From the Cursor app's state (`state.vscdb`, read with `sqlite3 -readonly`) Tower reads only the row's label: the cached email and the plan. It never reads, sends or changes the Cursor app's sign-in, so it cannot sign you out of Cursor. The flow follows OpenUsage (MIT). |
| Poll rate | On menu open (debounced: skipped if the last *attempt* was under 20 seconds ago, so an offline machine does not re-run request timeouts on every open), every 300 seconds on a timer, and on wake from sleep (`NSWorkspace.didWakeNotification`). The timer sits well inside the 15 minute freshness TTL, so the active account stays live with margin. |

### How remembered seats stay current

Claude Code renews its active login. Tower can renew a remembered seat only
after verifying that a different account is active. It uses the saved refresh
token within 30 minutes of expiry, when the expiry is unknown, or after an
HTTP 401 response. It saves the replacement credentials in the Keychain.

With **Remember Claude seats** off, the Swift app checks only the active
login. Other rows can still show earlier readings. See [Security](../SECURITY.md)
for the differences between the Swift and Rust apps.

### Signing, and why an owned item can refuse a rebuild

A Keychain item records which code signature can access it. The Swift and Rust
builders check the installed app in `~/Applications` and the selected output
before a local build. If either uses **Tower Dev** and the signing key is
unavailable, the build stops. Retry from a Terminal with access to that key.
An ad hoc signature is an option for a fresh build with no existing signature
to preserve. A failed Tower Dev signing attempt stops the build.

The check compares only the signer’s name. A second certificate called
**Tower Dev** passes, so saved accounts may ask for Keychain access again.
The Rust app is copied by hand. The check does not cover that copy.

- With **Tower Dev**, reusing the same certificate can preserve the designated
  requirement across builds. macOS can still pin the item to the
  `cdhash` of the build that last wrote it (its partition list; a self-signed identity has no
  team to pin to), so the next build gets -25293 until one re-trust. Measured 2026-12-21 with
  two builds signed by Tower Dev under one identifier.
- **Ad-hoc**: the signature is new per build, so the item written by yesterday's Tower answers
  `errSecAuthFailed` (-25293) or `errSecInteractionNotAllowed` (-25308) to today's. CI and
  `release-app.yml` always sign ad-hoc (no identity or signing secret exists there), so a CI
  artifact arrives in this case.
- **Installing a Swift artifact or release** with `scripts/install.sh` or
  `scripts/update.sh` uses the same signing policy. The installer re-signs a
  download when the key is available. If the installed app uses **Tower Dev**,
  a missing key stops the download. A local bundle already signed by **Tower Dev**
  needs no signing key to install. See `scripts/sign-app.sh`.
- The Swift installer copies the new app beside the installed copy. It checks
  the executable, bundle identifier and signature, including nested code, before
  stopping Tower. It also checks the signer when replacing a **Tower Dev** app.
  It waits up to three seconds for Tower to quit. If Tower is still running,
  the installer stops and leaves the installed app in place.
- If the swap or launch fails, the installer stops the replacement before
  restoring the previous copy. Open the restored app yourself at the path
  shown. On a first install, a failed launch removes the new app and tells
  you. If Tower will not quit, the installer leaves its files in place.
- If the restore fails or power is lost during the swap, the previous app
  may remain in a hidden `.tower-install.*` folder in `~/Applications`.
  The next install stops and shows the path to `previous.app`. Quit Tower,
  move any failed copy aside, then move the backup to `~/Applications/Tower.app`
  and open it yourself.

#### Creating the Tower Dev identity (once per machine)

Keychain Access:

1. Keychain Access, menu **Keychain Access > Certificate Assistant > Create a Certificate...**
2. Name `Tower Dev`, Identity Type **Self Signed Root**, Certificate Type **Code Signing**, then **Create**.
3. In the login keychain open the new `Tower Dev` certificate, expand **Trust**, and set
   **Code Signing** to **Always Trust**. Close the window and enter your password.
4. Check: `security find-identity -v -p codesigning` lists `"Tower Dev"`.

The `security` CLI equivalent (the key never leaves `$TMPDIR`, the bundle is deleted at the end):

```bash
work="$(mktemp -d)" && cd "$work"
printf '%s\n' '[req]' 'distinguished_name = dn' 'x509_extensions = ext' 'prompt = no' \
  '[dn]' 'CN = Tower Dev' \
  '[ext]' 'basicConstraints = critical, CA:false' 'keyUsage = critical, digitalSignature' \
  'extendedKeyUsage = critical, codeSigning' > tower-dev.cnf
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config tower-dev.cnf \
  -keyout tower-dev.key -out tower-dev.pem
export P12PASS="$(openssl rand -hex 16)"
# Homebrew OpenSSL 3 needs -legacy here, or `security import` rejects the bundle.
openssl pkcs12 -export -inkey tower-dev.key -in tower-dev.pem -name "Tower Dev" \
  -passout env:P12PASS -out tower-dev.p12
security import tower-dev.p12 -k ~/Library/Keychains/login.keychain-db -P "$P12PASS" -T /usr/bin/codesign
security add-trusted-cert -p codeSign -k ~/Library/Keychains/login.keychain-db tower-dev.pem
security find-identity -v -p codesigning
cd - && rm -rf "$work"
```

`-T /usr/bin/codesign` lets `codesign` use the key without a prompt; `add-trusted-cert` asks for
your password once. The next `scripts/build-app.sh` prints `Signing the app with Tower Dev.` Items the
previous ad-hoc builds wrote still refuse that first build once, and are re-created as described
below; after that, rebuilds read them silently.

#### What Tower does when an owned item refuses the build

- The roster **falls back to the CLI credential** (the live `Claude Code-credentials` item,
  read through Apple-signed `security`) plus every owned item this build can read. The
  active seat stays listed and refreshable.
- **Seat items are read once per launch.** The first listing is kept in memory, the vault's
  own writes and deletes are applied to it, and later refreshes are served from that copy.
  That first read is also the only one allowed to show the Keychain dialog: it is your one
  **Always Allow** chance to bless the current signer (one dialog per item the ACL does not
  yet cover). A denial, a dismissed dialog or a locked keychain is kept as that item's
  answer and asked again no sooner than 60 seconds later, always with interaction
  suppressed, so a refused item can never start a prompt storm. An unreadable item is never
  deleted, re-created or overwritten except as described below.
- The unreadable seat's row says **which item and which status**
  (`needs login: Keychain item Tower-seat-<email> unreadable (-25293); ...`) instead of a
  bare needs login, and it stays out of ranking.
- When the refused item is the **active seat**, the first refresh verifies the CLI credential
  against the profile endpoint, deletes that exact item (service, account, label) and writes
  a fresh one under the current signer. That happens **once per launch per token**: if the
  delete or write fails, it is logged and not retried until the next launch or a new login.
  Any other refused seat is re-created the same way at its next verified login.
- Every event is **one line** in the unified log and on stderr (`retained seat unreadable, ...`
  once per launch per item, `retained seat re-created ...` or `retained seat re-create failed, ...`),
  so how often this fires is countable. It never writes a trace file of its own:
  `log show --last 7d --predicate 'subsystem == "ai.yonyon.tower" AND category == "retention"'`.
- Each refresh logs how many `SecItemCopyMatching` calls it made (category `keychain`,
  `SecItemCopyMatching calls this refresh: N (launch total M)`); add `--debug` to see each call:
  `log show --last 1h --debug --predicate 'subsystem == "ai.yonyon.tower" AND category == "keychain"'`.

Two Keychain calls, not one: on macOS 26 the login keychain rejects a single
`SecItemCopyMatching` that combines `kSecMatchLimitAll` with `kSecReturnData` with
`errSecParam` (-50), even when nothing matches. Tower lists attributes first and then reads
each owned item on its own, which is also what makes the per-item fallback possible.

A passed `resets_at` permits reset arithmetic for the captured window. It does not
measure usage since that capture, so it cannot make an old snapshot current again.
Only a successful usage fetch advances `capturedAt`.

## Freshness

Trust is tracked per **window**, not per account. Every window is in one of three states:

| State | Meaning |
|---|---|
| `unknown` | Never captured, or no reading for that window. |
| `live` | The usage capture is at most 15 minutes old and contains a reading for this window. |
| `stale` | The capture is older than 15 minutes, or its timestamp is in the future. A reset cannot renew it. |

The freshness clock uses `capturedAt`, Tower's successful-fetch timestamp. The existing
15-minute TTL is stricter than every provider's shortest quota window, including Claude's
five hours. A snapshot older than that window therefore cannot regain room eligibility
when a reset passes. Missing windows remain unknown, and all of an account's ranked
windows must be live before its room can be compared.

Stale rows show `unknown since <age>` without percentages in the panel and CLI. They stay
visible in the unknown/resting section, sorted by name rather than cached room, and are
excluded from room ordering and every `next` fallback regardless of the resting filter.
`tower rotate` lists unknown seats with their age and Chrome profile separately from its
usable seats; it produces no login plan when every mapped seat is stale or capped.

Renewing a remembered seat lets Tower keep checking it. Only a successful usage
check makes its reading fresh.

## First run and Settings

You choose what Tower watches. On a fresh install the first run lists what Tower found
installed (by file and binary names only: no token, no Keychain item, no network) with one
toggle per provider, pre-filled ON for what it found. Nothing is read until you press
"Start watching"; "Skip, set up later" leaves everything off. An upgrade that already has
store rows keeps every provider on and never sees the first run.

Settings (the panel's "Settings…" button) holds the same choices, always editable:
Providers (one toggle each; OFF stops reading at once and hides the rows), Accounts (forget
one Claude seat, which retires it and drops its Tower Keychain item; add one by running
`claude` then `/login`), Alerts, General (start at login, remember seats, text size) and
Agents (MCP on or off, plus the two lines to register it). With MCP off, `tower mcp`
answers only `initialize` and `server/discover`, whose instructions say MCP is off. Every
other method (tools, resources, prompts, completion, ping, logging and every subscribe)
gets the JSON-RPC error -32001 with `data.code` `MCPDisabled`, and no resource
notification is pushed.

These are the user's consent, so only the panel writes them. `tower_config_get` reports
them under `settings.watch`. `tower_config_set` refuses `providers.<id>.enabled`,
`mcp.enabled`, `alerts.warn.5h`, `alerts.warn.7d`, `alerts.warn.fable` and `alerts.notify`
with `UserConsentRequired` ("change this in Tower Settings") and writes nothing.

## Configuration

`~/Library/Application Support/Tower/known-accounts.json` lists the accounts to
show as slots before they have ever been captured. Edit freely.

`retired-accounts.json` in the same directory hides explicitly retired Claude seats.
To return a seat to service, run `/login` in Claude Code with that account, then refresh
Tower. A verified active profile clears the old retirement and the usage response restores
its row and quota mirror. If usage cannot be read, its percentages remain unknown. A
retirement written while profile verification is in flight takes precedence; Tower asks
for `/login` and another refresh instead of silently undoing that change.

Two decision models sell prepaid credits, so the money section shows a credits group
beside OpenRouter: one header, then a row for TypeSafe's Jev and a row for Cloudflare's
Clef (Workers AI, Jev-API compatible). Neither can be read live: neither vendor publishes a
balance endpoint Tower can call. Each figure is entered by hand, carries its own as-of day,
turns amber under USD 10 and red under USD 5, and greys out after three days. Read Jev's
balance off the TypeSafe console's Billing page and Clef's off the Cloudflare dashboard,
then set each with the MCP tool `tower_config_set`: `key` `typesafe.balanceUSD` for Jev or
`cloudflare.clef.balanceUSD` for Clef (the older `typesafe.clef.balanceUSD` still works),
`value` the dollars left. Tower dates the entry today; `null` clears it. A model with no
entry has no row, and with neither entered the group is hidden. `tower status` prints both
under its `credits` heading, each row naming its vendor.

Nicknames default to the first six characters of the email's local part. To pick
your own, write `nicknames.json` in the same directory, for example
`{"work@example.com": "work"}`. It is read at launch.

The OpenRouter key comes from `OPENROUTER_API_KEY`, or from a command you set
(see the README, "Configuration").

Agent lane dispatches (optional): a directory holding the `dispatch-worktrees.jsonl`
and `lanes.jsonl` ledgers a dispatcher writes (for example a herdr plugin), named by
`TOWER_DISPATCH_LEDGER_DIR`, herdr's `HERDR_PLUGIN_STATE_DIR`, or
`defaults write ai.yonyon.tower dispatchLedgerDirectory <dir>`. Without one the lane
rows show no dispatch.

`TOWER_SUPPORT_DIR` points Tower at another store directory instead of
`~/Library/Application Support/Tower`. `TOWER_DEMO=1`, honoured only together with
`TOWER_SUPPORT_DIR`, makes that store a demo: the active login is read from
`<dir>/demo-credential.json` (`{"accessToken": "...", "emailHint": "..."}`) and never
from the Keychain, refresh never reaches the network, the quota mirror stays inside the
store, and this Mac's Chrome profiles, agent lanes, sessions, OpenRouter key, login item
and settings are not read or changed. Without the file the active seat is unverified.
Only `tower mcp` and `tower panelshot` run in demo mode; other verbs, and `TOWER_DEMO=1`
without `TOWER_SUPPORT_DIR`, exit 2. `python3 scripts/demo-store.py <dir> --active work`
writes an invented store whose `active-seat.json` is bound to its invented credential:

```
python3 scripts/demo-store.py /tmp/tower-demo --active work
TOWER_DEMO=1 TOWER_SUPPORT_DIR=/tmp/tower-demo tower mcp
```

When Tower cannot verify which seat the CLI holds, `tower_advice` keeps `kind`
`activeUnknown` and its summary names the roomiest seat and its room, for example
`no verified active seat; most room: side (88%)`. The panel banner reads the same.

## Caveats

- `/api/oauth/usage` is an **undocumented** endpoint used by the Claude Code client. It
  can change or disappear on any release. If the app goes blank, that is the first
  suspect.
- Cursor's `DashboardService/GetCurrentPeriodUsage` route and its sign-in routes are
  **undocumented** and can change with any Cursor release. Tower reads `autoPercentUsed` as
  **Cursor Models** and `apiPercentUsed` as **Other Models**, with the reset from
  `billingCycleEnd`. Missing readings stay unknown, never zero.
- Cursor's aggregate `totalCostCents` is model-rate usage cost in cents, not the amount
  billed or the fraction of either model pool. Tower does not divide it by the subscription
  price or show it as credits consumed. The old `cursor.monthlyCreditsUSD` override is no
  longer used.
- **Tower's Cursor sign-in ends or is refused**, and when it does the row does not vanish
  and does not read zero: its last capture ages into `unknown since <age>` after the
  freshness TTL, with `Connect Cursor in Tower` on the row and a **Connect Cursor** button.
  A `401`, `403` or `307` from the usage route, or `shouldLogout` from a renewal, all lead
  there. Signing in again in the Cursor app does not change it: Tower keeps its own sign-in.
- Cursor has two independent pools per **billing month**. Both appear by name in its row;
  ranking uses the more-used pool only when both readings are known. The mirror's
  `weeklyPct` stores that monthly maximum for compatibility, and `scoped` carries both
  named readings. Claude and Codex keep saying `7d`.
- It also rate-limits. An HTTP 429 from it is real and reachable, so after a failed refresh
  the menu-open retry backs off to 60 seconds instead of 20. A 429 shows up as
  `⚠️` in the menubar title alongside the last known number, not as a blank readout.
- Accounts show as "never captured" until you have been logged into them at least once
  while the app is installed. Two accounts sitting at "never captured" is expected until
  you log into each one.
- Only the currently active account can ever be refreshed. Inactive accounts drift (their
  windows go stale) until you next switch into them.
- Refresh failures surface in the UI, in the menubar header and on the affected account
  row, rather than being swallowed. The "last refreshed" age no longer advances when a
  refresh fails, so it always reflects the last reading that actually landed.
