#!/bin/bash
# Moves this Mac from the Swift Tower to the Rust one, or back. You quit the app;
# this script never stops, signals or restarts anything.
#
#   switch-to-rust.sh check                         is now a good moment? changes nothing
#   switch-to-rust.sh --apply --old-agent <label>   after you quit Tower: start the Rust app
#   switch-to-rust.sh --back --old-agent <label>    after you quit Tower-rs: start the Swift app
#
#   --old-agent <label>   the LaunchAgent that starts Tower.app
#   --app <Tower-rs.app>  the build to install (default: dist/Tower-rs.app)
#   --mcp-agent <label>   a LaunchAgent that serves `tower mcp` to several sessions;
#                         only named in the command this prints for you
#
# --apply and --back can be run again: each looks at what is there. Tower.app and
# the seats it remembers are left as they are.
#
# Whether an app runs is read from the lock file it holds. The Rust app holds its
# own and the Swift app's, so neither can start beside the other.
set -euo pipefail
unset TOWER_DEMO TOWER_SUPPORT_DIR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SELF="$ROOT/rust/scripts/$(basename "${BASH_SOURCE[0]}")"
HOME="$(cd "$HOME" && pwd -P)"
export HOME
DOMAIN="gui/$(id -u)"
SUPPORT="$HOME/Library/Application Support/Tower"
SWIFT_LOCK="$SUPPORT/.gui-instance.lock"
RUST_LOCK="$SUPPORT/.gui-instance-rs.lock"
AGENTS="$HOME/Library/LaunchAgents"
RUST_LABEL="ai.yonyon.tower.rs"
SWIFT_BIN="$HOME/Applications/Tower.app/Contents/MacOS/Tower"
RUST_APP="$HOME/Applications/Tower-rs.app"
RUST_BIN="$RUST_APP/Contents/MacOS/tower-rs"
LINK="$HOME/.local/bin/tower"

mode="" old_agent="" mcp_agent="" app="$ROOT/dist/Tower-rs.app"
fail() { echo "ERROR: $*" >&2; exit 1; }
run() { printf '  '; printf ' %q' "$@"; echo; "$@"; }
while [ "$#" -gt 0 ]; do
  case "$1" in
    check|--apply|--back) [ -z "$mode" ] || fail "one of check, --apply, --back"; mode="$1"; shift ;;
    --old-agent|--mcp-agent|--app)
      [ "$#" -ge 2 ] || fail "$1 needs a value"
      case "$1" in --old-agent) old_agent="$2" ;; --mcp-agent) mcp_agent="$2" ;; --app) app="$2" ;; esac
      shift 2 ;;
    *) fail "unknown argument: $1 (the usage is at the top of this script)" ;;
  esac
done
[ -n "$mode" ] || fail "say check, --apply or --back (the usage is at the top of this script)"
[ -x "$SWIFT_BIN" ] || fail "no Swift app at $SWIFT_BIN"
command_line() { printf '%q' "$SELF"; printf ' %s' "$@"; }
BACK="$(command_line --back --old-agent "${old_agent:-<label>}")"

# Trying a lock takes it for an instant, so never try while an app is starting.
held() {
  local code=0
  [ -e "$1" ] || return 1
  [ -f "$1" ] || fail "cannot tell whether Tower runs: $1 is not a file"
  lockf -k -n -s -t 0 "$1" true 2>/dev/null || code=$?
  case "$code" in
    0) return 1 ;;
    75) return 0 ;;
    *) fail "cannot tell whether Tower runs: $1 does not answer (lockf $code)" ;;
  esac
}
# RUNS: none, swift or rust.
who_runs() {
  if held "$RUST_LOCK"; then RUNS="rust"; elif held "$SWIFT_LOCK"; then RUNS="swift"; else RUNS="none"; fi
}

# Does launchd start this agent at login?
at_login() {
  local list
  list="$(launchctl print-disabled "$DOMAIN")" || fail "launchctl does not say what starts at login"
  case "$list" in *"\"$1\" => disabled"*|*"\"$1\" => true"*) return 1 ;; esac
  [ -f "$AGENTS/$1.plist" ]
}

start() { # label, what who_runs must then say
  run launchctl enable "$DOMAIN/$1" || true
  # Already loaded, as after a Quit: bootstrap refuses, kickstart starts it.
  run launchctl bootstrap "$DOMAIN" "$AGENTS/$1.plist" || run launchctl kickstart "$DOMAIN/$1" || true
  for _ in 1 2 3 4 5; do
    sleep 3
    who_runs
    if [ "$RUNS" = "$2" ]; then return 0; fi
  done
  return 1
}

# The whole result, read back: who runs (twice, so it stays up), the link, and
# which one of the two starts at login.
prove() { # who, link target, label that starts at login, label that does not
  sleep 3
  who_runs
  [ "$RUNS" = "$1" ] || { echo "not proven: the $1 app does not run" >&2; return 1; }
  [ "$(readlink "$LINK")" = "$2" ] || { echo "not proven: $LINK does not point at it" >&2; return 1; }
  at_login "$3" || { echo "not proven: $3 does not start at login" >&2; return 1; }
  if at_login "$4"; then echo "not proven: $4 still starts at login too" >&2; return 1; fi
  echo "Proven: the $1 app runs, tower points at it, and only it starts at login."
}

# The new build, against the invented store only.
demo() { TOWER_DEMO=1 TOWER_SUPPORT_DIR="$ROOT/rust/tests/fixtures/demo-store" "$app/Contents/MacOS/tower-rs" "$@"; }
check_build() {
  local verbs
  [ -x "$app/Contents/MacOS/tower-rs" ] || fail "no app at $app; build it with rust/scripts/build-app-rs.sh"
  codesign --verify --deep --strict "$app" || fail "$app does not verify"
  verbs="$(demo no-such-verb 2>&1 || true)"
  case "$verbs" in *swift-renewal-idle*) ;; *) fail "$app is too old for this script" ;; esac
}

if [ "$mode" = "check" ]; then
  check_build
  who_runs
  spare=15
  [ "$RUNS" != "rust" ] || spare=10
  if ! said="$(
    printf '%s\n' \
      '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"switch-to-rust","version":"1"}}}' \
      '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
      '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tower_seats","arguments":{}}}' \
      '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tower_accounts","arguments":{}}}' |
      { perl -e 'alarm shift; exec @ARGV' 20 "$SWIFT_BIN" mcp 2>/dev/null || true; } |
      demo swift-renewal-idle "$spare" 2>&1
  )"; then
    fail "not now: $said"
  fi
  echo "Good moment: $said."
  echo
  echo "The risk that is left: the Swift app also renews a seat when the provider rejects"
  echo "its token early, and nothing outside can see that. In the rare case that it"
  echo "happens just as the app ends, that one seat needs a new sign-in."
  if [ "$RUNS" = "swift" ]; then
    echo
    echo "Now quit Tower from its menu, then run:"
    echo "  $(command_line --apply --old-agent "${old_agent:-<label>}" --mcp-agent "${mcp_agent:-<label>}")"
  fi
  exit 0
fi

# ---- --apply and --back ------------------------------------------------------
[ -n "$old_agent" ] || fail "--old-agent <label> is missing: the LaunchAgent in $AGENTS that starts Tower.app"
grep -qF "<string>$SWIFT_BIN</string>" "$AGENTS/$old_agent.plist" 2>/dev/null ||
  fail "$old_agent is not a LaunchAgent that starts $SWIFT_BIN"
[ -L "$LINK" ] || fail "$LINK is not a link; this script only moves a link"
case "$(readlink "$LINK")" in "$SWIFT_BIN"|"$RUST_BIN") ;; *) fail "$LINK points at neither app" ;; esac
who_runs
restart="launchctl kill SIGTERM $DOMAIN/${mcp_agent:-<the agent that serves tower mcp>}"

if [ "$mode" = "--apply" ]; then
  [ "$RUNS" != "swift" ] || fail "Tower still runs. Run check, quit Tower from its menu, then run this again"
  check_build
  if ! diff -rq "$app" "$RUST_APP" >/dev/null 2>&1; then
    [ "$RUNS" = "none" ] || fail "another build of the Rust app runs; quit it from its menu, then run this again"
    if [ -e "$RUST_APP" ]; then run mv "$RUST_APP" "$RUST_APP.before-$(date +%Y%m%d-%H%M%S)"; fi
    run ditto "$app" "$RUST_APP"
  fi
  stuck() { fail "$1. To go back to the Swift app: $BACK"; }
  run launchctl disable "$DOMAIN/$old_agent" || stuck "$old_agent could not be turned off"
  run "$RUST_BIN" login-item on || stuck "start at login could not be set"
  if [ "$RUNS" = "none" ]; then start "$RUST_LABEL" rust || stuck "the Rust app did not start"; fi
  run ln -sfn "$RUST_BIN" "$LINK" || stuck "the link could not be moved"
  prove rust "$RUST_BIN" "$RUST_LABEL" "$old_agent" || stuck "the switch is not complete"
  cat <<EOF

Yours now, in this order:
  1. Right away, restart the shared MCP server, which still runs the Swift app:
       $(command_line check) && $restart
  2. In the panel press Re-trust and choose Allow, NOT Always Allow: that would
     change the Swift app's own Keychain item, and the Swift app then ignores it.
  3. When you are sure you will not go back: tower switch-final
     It refuses while anything still runs the Swift app. Until then a copied seat is
     read only while its current token lasts, a few hours. After it, the Swift app
     needs a sign-in per seat.
To go back: quit Tower-rs from its menu, then
       $BACK
EOF
  exit 0
fi

[ "$RUNS" != "rust" ] || fail "the Rust app still runs. Quit it from its menu (it saves a running renewal first), then run this again"
stuck() { fail "$1. Run this again: $BACK"; }
run rm -f "$AGENTS/$RUST_LABEL.plist" || stuck "the Rust app's start at login could not be removed"
if [ "$RUNS" = "none" ]; then
  start "$old_agent" swift || stuck "the Swift app did not start"
else
  run launchctl enable "$DOMAIN/$old_agent" || stuck "$old_agent could not be turned on"
fi
run ln -sfn "$SWIFT_BIN" "$LINK" || stuck "the link could not be moved"
prove swift "$SWIFT_BIN" "$old_agent" "$RUST_LABEL" || stuck "the way back is not complete"
echo
echo "If the shared MCP server was restarted after the switch, restart it again:"
echo "  $restart"
echo "If you had already run switch-final, each remembered seat needs one sign-in."
