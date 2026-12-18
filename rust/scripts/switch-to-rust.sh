#!/bin/bash
# Makes the Rust Tower the only Tower running on this Mac, or puts the Swift one
# back. Without --apply it is a dry run: it checks, prints every step, changes
# nothing.
#
#   rust/scripts/switch-to-rust.sh [options]             dry run of the switch
#   rust/scripts/switch-to-rust.sh --apply [options]     the switch
#   rust/scripts/switch-to-rust.sh --back                dry run of the way back
#   rust/scripts/switch-to-rust.sh --back --apply        the way back
#
# Options of the switch (the way back reads them from the saved state):
#   --app <Tower-rs.app>    the build to install (default: dist/Tower-rs.app)
#   --mcp-agent <label>     a LaunchAgent that serves `~/.local/bin/tower mcp` to
#                           several sessions; restarted to pick up the new binary
#   --mcp-health <url>      answers 200 when that agent is up
#   --wait <seconds>        how long to wait for the first quota-cache.json (180)
#
# What it changes: ~/Applications/Tower-rs.app, the ~/.local/bin/tower link, the
# Rust app's own start at login, and which of the two apps launchd runs.
#
# What it never touches: Tower.app, the Swift app's LaunchAgent file, and the
# seats it remembers in the Keychain. Those stay whole until you run
# `tower-rs switch-final`, so the way back needs no new sign-in before that.
#
# The app being stopped is stopped under the seat lock. Both apps hold that lock
# while they renew a seat, and a refresh token works once: killing an app between
# the renewal and the save would lose the seat. No lock, no switch.
set -euo pipefail
unset TOWER_DEMO TOWER_SUPPORT_DIR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SELF="$ROOT/rust/scripts/$(basename "${BASH_SOURCE[0]}")"
SWIFT_LABEL="ai.yonatan-hq.claude-limits"
RUST_LABEL="ai.yonyon.tower.rs"
DOMAIN="gui/$(id -u)"
APPS="$HOME/Applications"
LINK="$HOME/.local/bin/tower"
AGENTS="$HOME/Library/LaunchAgents"
SUPPORT="$HOME/Library/Application Support/Tower"
SEAT_LOCK="$SUPPORT/.seat-keychain.lock"
STATE="$SUPPORT/switch-to-rust"
MIRROR="$HOME/.claude/quota-cache.json"
SWIFT_BIN="$APPS/Tower.app/Contents/MacOS/Tower"
RUST_BIN="$APPS/Tower-rs.app/Contents/MacOS/tower-rs"
LOCK_WAIT="${TOWER_SWITCH_LOCK_WAIT:-30}"

apply=0
direction="switch"
app="$ROOT/dist/Tower-rs.app"
mcp_agent=""
mcp_health=""
wait_s=180

fail() { echo "ERROR: $*" >&2; exit 1; }
step() { echo "==> $*"; }

while [ "$#" -gt 0 ]; do
  case "$1" in
    --dry-run) apply=0; shift ;;
    --apply) apply=1; shift ;;
    --back) direction="back"; shift ;;
    --app|--mcp-agent|--mcp-health|--wait)
      [ "$#" -ge 2 ] || fail "$1 needs a value"
      case "$1" in
        --app) app="$2" ;;
        --mcp-agent) mcp_agent="$2" ;;
        --mcp-health) mcp_health="$2" ;;
        --wait) wait_s="$2" ;;
      esac
      shift 2 ;;
    *) fail "unknown argument: $1 (the usage is at the top of this script)" ;;
  esac
done

# Every change goes through here: printed in a dry run, printed and done otherwise.
run() {
  if [ "$apply" = 1 ]; then printf '    run:'; else printf '    would run:'; fi
  printf ' %q' "$@"
  printf '\n'
  [ "$apply" = 1 ] || return 0
  "$@"
}

# ---- the seat lock ---------------------------------------------------------
# Held on descriptor 9, so it ends with this process whatever happens.
take_seat_lock() {
  step "take the seat lock: $SEAT_LOCK"
  if [ "$apply" != 1 ] && [ ! -e "$SEAT_LOCK" ]; then
    echo "    not there yet; --apply creates it"
    return 0
  fi
  [ ! -d "$SEAT_LOCK" ] || fail "no seat lock, no switch: $SEAT_LOCK is a directory"
  if [ "$apply" = 1 ]; then
    { exec 9>>"$SEAT_LOCK"; } 2>/dev/null || fail "no seat lock, no switch: $SEAT_LOCK would not open"
  else
    { exec 9<"$SEAT_LOCK"; } 2>/dev/null || fail "no seat lock, no switch: $SEAT_LOCK would not open"
  fi
  lockf -s -t "$LOCK_WAIT" 9 ||
    fail "no seat lock, no switch: another Tower kept it for ${LOCK_WAIT}s; try again in a minute"
  if [ "$apply" = 1 ]; then
    echo "    held"
  else
    release_seat_lock
    echo "    free (a dry run lets it go at once)"
  fi
}

release_seat_lock() { exec 9>&-; }

# ---- the two apps ----------------------------------------------------------
loaded() { launchctl print "$DOMAIN/$1" >/dev/null 2>&1; }

# The menu bar process of one bundle. The same binary also serves `mcp`, which
# must be left alone, so only a command line with no verb, or `ui`, matches.
gui_pids() { pgrep -f "^$1( ui)?\$" || true; }

stop_app() {
  local label="$1" binary="$2" pid
  if loaded "$label"; then run launchctl bootout "$DOMAIN/$label"; fi
  for pid in $(gui_pids "$binary"); do
    # It may have ended with its launchd job a moment ago.
    run kill "$pid" || true
  done
  [ "$apply" = 1 ] || return 0
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -n "$(gui_pids "$binary")" ] || return 0
    sleep 1
  done
  echo "$binary did not stop" >&2
  return 1
}

start_app() {
  run launchctl enable "$DOMAIN/$1"
  run launchctl bootstrap "$DOMAIN" "$AGENTS/$1.plist"
}

restart_mcp() {
  if [ -z "$mcp_agent" ]; then
    echo "    none named with --mcp-agent"
    return 0
  fi
  run launchctl kickstart -k "$DOMAIN/$mcp_agent"
  if [ "$apply" != 1 ] || [ -z "$mcp_health" ]; then return 0; fi
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    if curl -fsS -m 3 -o /dev/null "$mcp_health" 2>/dev/null; then return 0; fi
    sleep 2
  done
  echo "$mcp_agent did not answer at $mcp_health" >&2
  return 1
}

# `tower mcp` must answer the tool the local readers call. Reads the store only.
answers_mcp() {
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tower_accounts","arguments":{}}}' |
    "$1" mcp 2>/dev/null | grep -q '"isActive"'
}

mtime() { stat -f %m "$1" 2>/dev/null || echo 0; }

# ---- the way back ----------------------------------------------------------
if [ "$direction" = "back" ]; then
  [ -f "$STATE/link" ] || fail "no saved state in $STATE: there is no switch to undo"
  old_target="$(cat "$STATE/link")"
  mcp_agent="$(cat "$STATE/mcp-agent")"
  mcp_health="$(cat "$STATE/mcp-health")"

  take_seat_lock

  step "stop the Rust app and its start at login"
  stop_app "$RUST_LABEL" "$RUST_BIN"
  if [ -x "$RUST_BIN" ] && [ -f "$AGENTS/$RUST_LABEL.plist" ]; then run "$RUST_BIN" login-item off; fi

  step "put back the Rust app that was there before, if any"
  if [ -d "$STATE/Tower-rs.app" ] || [ -f "$STATE/installed" ]; then
    if [ -d "$APPS/Tower-rs.app" ]; then run mv "$APPS/Tower-rs.app" "$STATE/undone-Tower-rs.app"; fi
    if [ -d "$STATE/Tower-rs.app" ]; then run mv "$STATE/Tower-rs.app" "$APPS/Tower-rs.app"; fi
  fi

  step "point $LINK back at $old_target"
  run ln -sfn "$old_target" "$LINK"

  release_seat_lock
  step "start the Swift app, now and at every login"
  if loaded "$SWIFT_LABEL"; then echo "    already running"; else start_app "$SWIFT_LABEL"; fi

  step "restart the shared MCP server"
  restart_mcp

  step "keep the saved state under another name"
  run mv "$STATE" "$STATE.undone-$(date +%Y%m%d-%H%M%S)"
  echo
  if [ "$apply" = 1 ]; then
    echo "Back on the Swift app."
    echo "If you had already run switch-final, each remembered seat needs one sign-in."
  else
    echo "Dry run: nothing was changed. Add --apply to go back."
  fi
  exit 0
fi

# ---- checks before the switch: reads only ----------------------------------
app_bin="$app/Contents/MacOS/tower-rs"
step "check the new build: $app"
[ -x "$app_bin" ] || fail "no app at $app; build it with rust/scripts/build-app-rs.sh"
codesign --verify --deep --strict "$app" || fail "$app does not verify"
answers_mcp "$app_bin" || fail "$app does not answer tower_accounts"
verbs="$("$app_bin" no-such-verb 2>&1 || true)"
case "$verbs" in
  *switch-final*) ;;
  *) fail "$app is too old: it would renew the Swift app's seats without asking" ;;
esac
if codesign -dv "$app" 2>&1 | grep -q '^Signature=adhoc'; then
  echo "    NOTE: signed ad hoc, so the Keychain asks again after every later build."
  echo "          rust/scripts/build-app-rs.sh signs with a local identity if there is one."
fi

step "check that this switch can be undone"
[ -L "$LINK" ] || fail "$LINK is not a link; this script only moves a link"
old_target="$(readlink "$LINK")"
[ "$old_target" != "$RUST_BIN" ] || fail "$LINK already points at the Rust app"
[ -x "$SWIFT_BIN" ] || fail "no Swift app at $APPS/Tower.app: there would be no way back"
[ -f "$AGENTS/$SWIFT_LABEL.plist" ] || fail "no LaunchAgent $SWIFT_LABEL: --back could not start the Swift app"
[ ! -e "$STATE" ] || fail "$STATE exists: a switch is already in place; undo it with --back --apply"
if [ -n "$mcp_agent" ]; then
  [ -f "$AGENTS/$mcp_agent.plist" ] || fail "no LaunchAgent $mcp_agent"
  grep -qF "$LINK" "$AGENTS/$mcp_agent.plist" ||
    fail "$mcp_agent does not start $LINK, so moving the link would not move it"
fi
echo "    yes"

take_seat_lock

# ---- the switch ------------------------------------------------------------
undo() {
  local code=$?
  trap - EXIT
  [ "$code" -ne 0 ] || return 0
  echo "A step failed; undoing the switch." >&2
  # The undo takes the lock itself, in its own process.
  release_seat_lock
  /bin/bash "$SELF" --back --apply >&2 ||
    echo "The undo failed too. What it needs is in $STATE" >&2
  exit "$code"
}

step "save what the way back needs in $STATE"
run mkdir -p "$STATE"
if [ "$apply" = 1 ]; then
  printf '%s' "$mcp_agent" > "$STATE/mcp-agent"
  printf '%s' "$mcp_health" > "$STATE/mcp-health"
  for f in accounts.json active-seat.json; do
    if [ -f "$SUPPORT/$f" ]; then cp -p "$SUPPORT/$f" "$STATE/$f"; fi
  done
  # Last: this file is what makes the state usable.
  printf '%s' "$old_target" > "$STATE/link"
  trap undo EXIT
else
  echo "    would save: where $LINK points ($old_target), the MCP agent, a copy of the store"
fi

step "stop the Swift app and keep it from starting at login (nothing of it is removed)"
stop_app "$SWIFT_LABEL" "$SWIFT_BIN"
run launchctl disable "$DOMAIN/$SWIFT_LABEL"

step "install the new Tower-rs.app (an older one moves into the saved state)"
stop_app "$RUST_LABEL" "$RUST_BIN"
if [ -d "$APPS/Tower-rs.app" ]; then run mv "$APPS/Tower-rs.app" "$STATE/Tower-rs.app"; fi
run touch "$STATE/installed"
run ditto "$app" "$APPS/Tower-rs.app"

step "point $LINK at it (now: $old_target)"
run ln -sfn "$RUST_BIN" "$LINK"

release_seat_lock
before="$(mtime "$MIRROR")"
step "start the Rust app, now and at every login"
run "$RUST_BIN" login-item on
start_app "$RUST_LABEL"

step "restart the shared MCP server"
restart_mcp

step "check that tower answers and that the Rust app writes $MIRROR"
if [ "$apply" != 1 ]; then
  echo "    would wait up to ${wait_s}s, and undo everything above if it does not"
  echo
  echo "Dry run: nothing was changed. Add --apply to switch."
  exit 0
fi
answers_mcp "$LINK" || fail "$LINK does not answer tower_accounts"
waited=0
while [ "$(mtime "$MIRROR")" -le "$before" ]; do
  [ "$waited" -lt "$wait_s" ] || fail "no new $MIRROR after ${wait_s}s"
  sleep 1
  waited=$((waited + 1))
done
trap - EXIT

cat <<EOF

The Rust app is the only Tower running. The Swift app and its seats are untouched.

Two steps are yours:
  1. Open the panel, press Re-trust, and choose Allow when macOS asks, NOT Always
     Allow: that changes the Swift app's own Keychain item, and the Swift app then
     ignores it. This copies the remembered seats.
  2. When you are sure you will not go back: tower switch-final
     Until then a copied seat is read only while its current token lasts, a few
     hours, and its row says so. After it, the Swift app needs a sign-in per seat.

The way back: rust/scripts/switch-to-rust.sh --back --apply
EOF
