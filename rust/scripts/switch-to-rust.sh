#!/bin/bash
# Makes the Rust Tower the only Tower running on this Mac, or puts the Swift one
# back. Without --apply it is a dry run: it checks, prints every step, changes
# nothing, and runs the new build only against an invented store.
#
#   rust/scripts/switch-to-rust.sh --old-agent <label> [options]   dry run
#   rust/scripts/switch-to-rust.sh --apply --old-agent <label> [options]
#   rust/scripts/switch-to-rust.sh --back                dry run of the way back
#   rust/scripts/switch-to-rust.sh --back --apply        the way back; safe to repeat
#
# Options of the switch (the way back reads them from the saved state):
#   --old-agent <label>     the LaunchAgent that starts Tower.app (required)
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
# Stopping the Swift app: it asks the provider for a new token before it takes the
# seat lock, so holding that lock proves nothing and this script never holds it.
# Right before each stop it asks the Swift app when its seats fall due instead,
# and refuses unless every one is well before its time. risk() says what is left.
# The Rust app needs none of this: on a stop it ends between renewals by itself.
set -euo pipefail
unset TOWER_DEMO TOWER_SUPPORT_DIR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SELF="$ROOT/rust/scripts/$(basename "${BASH_SOURCE[0]}")"
HOME="$(cd "$HOME" && pwd -P)"
export HOME
ME="$(id -u)"
RUST_LABEL="ai.yonyon.tower.rs"
DOMAIN="gui/$ME"
APPS="$HOME/Applications"
LINK="$HOME/.local/bin/tower"
AGENTS="$HOME/Library/LaunchAgents"
SUPPORT="$HOME/Library/Application Support/Tower"
STATE="$SUPPORT/switch-to-rust"
MIRROR="$HOME/.claude/quota-cache.json"
SWIFT_BIN="$APPS/Tower.app/Contents/MacOS/Tower"
RUST_BIN="$APPS/Tower-rs.app/Contents/MacOS/tower-rs"
# Minutes every seat must be away from its due time: more before the first stop,
# because the second one comes a little later.
SPARE_APP=15
SPARE_MCP=10

apply=0
direction="switch"
app="$ROOT/dist/Tower-rs.app"
old_agent=""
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
    --app|--old-agent|--mcp-agent|--mcp-health|--wait)
      [ "$#" -ge 2 ] || fail "$1 needs a value"
      case "$1" in
        --app) app="$2" ;;
        --old-agent) old_agent="$2" ;;
        --mcp-agent) mcp_agent="$2" ;;
        --mcp-health) mcp_health="$2" ;;
        --wait) wait_s="$2" ;;
      esac
      shift 2 ;;
    *) fail "unknown argument: $1 (the usage is at the top of this script)" ;;
  esac
done
case "$wait_s" in ''|*[!0-9]*) fail "--wait needs whole seconds" ;; esac

# Every change goes through here: printed in a dry run, printed and done otherwise.
run() {
  if [ "$apply" = 1 ]; then printf '    run:'; else printf '    would run:'; fi
  printf ' %q' "$@"
  printf '\n'
  [ "$apply" = 1 ] || return 0
  "$@"
}

risk() {
  cat <<'EOF'
==> THE RISK THAT IS LEFT
    The Swift app also renews a seat when the provider rejects its token early.
    That cannot be seen from outside. If it happens in the moment the app is
    stopped, that seat's new token is lost and it costs one sign-in for that seat.
    Waiting for seats that are not due makes this unlikely, not impossible.
EOF
}

# ---- what is running -------------------------------------------------------
# Each of these sets its answer in a variable and returns 1 with the reason in WHY
# when it cannot tell. A caller must not read "cannot tell" as "not running".
WHY=""

# JOB: absent or loaded. JOB_PID: its process, empty when it has none.
job() {
  local out code=0
  JOB="" JOB_PID=""
  out="$(launchctl print "$DOMAIN/$1" 2>&1)" || code=$?
  case "$code" in
    0) ;;
    113) JOB="absent"; return 0 ;;
    *) WHY="launchctl could not look up $1 (exit $code)"; return 1 ;;
  esac
  JOB="loaded"
  JOB_PID="$(printf '%s\n' "$out" | sed -nE 's/^[[:space:]]*pid = ([0-9]+)$/\1/p' | head -n 1)"
}

# PROCS: every process, as "pid ppid uid command".
processes() {
  if ! PROCS="$(ps -axww -o pid= -o ppid= -o uid= -o command= 2>/dev/null)" || [ -z "$PROCS" ]; then
    WHY="ps could not list the processes"
    return 1
  fi
}

# Is this process really running that file? A command line can say anything.
runs_file() {
  local out
  out="$(lsof -a -p "$1" -d txt -Fn 2>/dev/null | sed -n 's/^n//p' | head -n 1)" || out=""
  if [ -z "$out" ]; then WHY="lsof could not say what process $1 runs"; return 1; fi
  if [ "$out" != "$2" ]; then WHY="process $1 says it is $2 but runs another file"; return 1; fi
}

# GUI: the menu bar processes of one app, this user's only. The same binary also
# serves `mcp` and the CLI verbs, so only no verb, or `ui`, counts. A Tower from
# any other folder is an answer nobody here can act on.
gui() {
  local pid ppid uid cmd
  GUI=""
  processes || return 1
  while read -r pid ppid uid cmd; do
    [ "$uid" = "$ME" ] || continue
    case "$cmd" in
      "$1"|"$1 ui")
        runs_file "$pid" "$1" || return 1
        GUI="${GUI:+$GUI }$pid" ;;
      "$SWIFT_BIN"|"$SWIFT_BIN ui"|"$RUST_BIN"|"$RUST_BIN ui") ;;
      */MacOS/Tower|*/MacOS/Tower\ ui|*/tower-rs|*/tower-rs\ ui)
        WHY="another copy of Tower runs (process $pid, child of $ppid); quit it first"
        return 1 ;;
    esac
  done <<<"$PROCS"
}

# The app is either fully stopped, or runs as its LaunchAgent's only process.
# Anything else was started by hand: this script would not know how to undo it.
# APP: stopped or running.
app_state() {
  job "$1" || return 1
  gui "$2" || return 1
  if [ -z "$GUI" ]; then
    if [ -n "$JOB_PID" ]; then WHY="$1 runs something other than $2"; return 1; fi
    APP="stopped"
    return 0
  fi
  if [ "$GUI" != "$JOB_PID" ]; then
    WHY="$2 runs outside its LaunchAgent $1; quit it from its panel, then: launchctl kickstart $DOMAIN/$1"
    return 1
  fi
  APP="running"
}

# The first app runs, the second does not, and neither is in doubt.
alone() {
  local pid
  app_state "$1" "$2" || return 1
  if [ "$APP" != "running" ]; then WHY="$2 is not running"; return 1; fi
  pid="$GUI"
  app_state "$3" "$4" || return 1
  if [ "$APP" != "stopped" ] || [ "$JOB" != "absent" ]; then WHY="$4 is still running"; return 1; fi
  ALONE_PID="$pid"
}

# Alone, as the same process, for five looks a second apart.
proven_alone() {
  local tries=0 steady=0 last=""
  [ "$apply" = 1 ] || { echo "    would wait until it runs alone and stays up"; return 0; }
  WHY=""
  while [ "$tries" -lt 40 ]; do
    if alone "$@"; then
      if [ "$ALONE_PID" = "$last" ]; then steady=$((steady + 1)); else steady=1; fi
      last="$ALONE_PID"
      if [ "$steady" -ge 5 ]; then echo "    it runs, alone"; return 0; fi
    else
      steady=0 last=""
    fi
    tries=$((tries + 1))
    sleep 1
  done
  [ -n "$WHY" ] || WHY="$2 does not stay up"
  return 1
}

# ---- stop and start --------------------------------------------------------
# launchd gives a job its own ExitTimeOut to end; the Rust app's is three minutes,
# for a renewal that is under way.
stop_app() {
  local tries=0
  app_state "$1" "$2" || return 1
  if [ "$JOB" = "absent" ]; then echo "    not running"; return 0; fi
  run launchctl bootout "$DOMAIN/$1" || true
  [ "$apply" = 1 ] || return 0
  while [ "$tries" -lt 200 ]; do
    if app_state "$1" "$2" && [ "$JOB" = "absent" ] && [ "$APP" = "stopped" ]; then return 0; fi
    tries=$((tries + 1))
    sleep 1
  done
  WHY="$2 did not stop"
  return 1
}

start_app() {
  run launchctl enable "$DOMAIN/$1" || { WHY="$1 could not be enabled"; return 1; }
  run launchctl bootstrap "$DOMAIN" "$AGENTS/$1.plist" || { WHY="$1 did not start"; return 1; }
}

# ENABLED: enabled, disabled, or unset (launchd has no entry for it).
enabled_state() {
  local out
  out="$(launchctl print-disabled "$DOMAIN" 2>/dev/null)" ||
    { WHY="launchctl could not say which agents are disabled"; return 1; }
  case "$(printf '%s\n' "$out" | grep -F "\"$1\" =>" | head -n 1)" in
    *"=> disabled"*|*"=> true"*) ENABLED="disabled" ;;
    *"=> enabled"*|*"=> false"*) ENABLED="enabled" ;;
    "") ENABLED="unset" ;;
    *) WHY="launchctl's answer about $1 is not one this script knows"; return 1 ;;
  esac
}

# ---- the new build, away from this user's data -----------------------------
SCRATCH=""
cleanup() { if [ -n "$SCRATCH" ]; then rm -rf "$SCRATCH"; fi; }
trap cleanup EXIT

demo() { TOWER_DEMO=1 TOWER_SUPPORT_DIR="$SCRATCH" "$app_bin" "$@"; }

# `mcp` must answer the tool the local readers call. Reads the store only.
ACCOUNTS_CALL='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tower_accounts","arguments":{}}}'
answers_accounts() { grep -q '"isActive"'; }

# ---- is it a good moment to stop the Swift app? ----------------------------
# Its own answer goes straight into the check, which names no seat. The new build
# only reads that text here; it still runs against the invented store.
seats_not_due() {
  local said
  echo "    ask the Swift app whether any seat is due within $1 minutes"
  [ "$apply" = 1 ] || { echo "    would refuse unless every seat is further away than that"; return 0; }
  if ! said="$(
    printf '%s\n' \
      '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"switch-to-rust","version":"1"}}}' \
      '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
      '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tower_seats","arguments":{}}}' |
      { perl -e 'alarm shift; exec @ARGV' 20 "$SWIFT_BIN" mcp 2>/dev/null || true; } |
      demo swift-renewal-idle "$1" 2>&1
  )"; then
    WHY="not now: $said"
    return 1
  fi
  echo "    $said"
}

# ---- the shared MCP server -------------------------------------------------
# MCP_CHILD: the `tower mcp` process under that agent, and MCP_FILE: the app it
# belongs to (swift, rust). Both empty when there is none.
mcp_child() {
  local pid ppid uid cmd family before=""
  MCP_CHILD="" MCP_FILE=""
  job "$mcp_agent" || return 1
  [ -n "$JOB_PID" ] || return 0
  processes || return 1
  family=" $JOB_PID "
  # A child can have a lower pid than its parent: look again until no more turn up.
  while [ "$before" != "$family" ]; do
    before="$family"
    while read -r pid ppid uid cmd; do
      case "$family" in *" $pid "*) continue ;; esac
      case "$family" in *" $ppid "*) family="$family$pid " ;; esac
    done <<<"$PROCS"
  done
  while read -r pid ppid uid cmd; do
    case "$family" in *" $pid "*) ;; *) continue ;; esac
    case "$cmd" in "$LINK mcp"|"$SWIFT_BIN mcp"|"$RUST_BIN mcp") ;; *) continue ;; esac
    if [ "$uid" != "$ME" ] || [ -n "$MCP_CHILD" ]; then
      WHY="$mcp_agent has a tower process this script does not expect ($pid)"
      return 1
    fi
    MCP_CHILD="$pid"
    if runs_file "$pid" "$SWIFT_BIN"; then MCP_FILE="swift"
    elif runs_file "$pid" "$RUST_BIN"; then MCP_FILE="rust"
    else return 1; fi
  done <<<"$PROCS"
}

mcp_healthy() { [ -z "$mcp_health" ] || curl -fsS -m 3 -o /dev/null "$mcp_health" 2>/dev/null; }

# Until the agent serves the app we want, from a new process. launchd restarts a
# kept-alive agent by itself, up to 30 s later.
mcp_serves() {
  local want="$1" old="$2" tries=0
  while [ "$tries" -lt 90 ]; do
    if mcp_child; then
      if [ -n "$MCP_CHILD" ] && [ "$MCP_CHILD" != "$old" ] && [ "$MCP_FILE" = "$want" ] && mcp_healthy; then
        echo "    $mcp_agent now serves the $want app"
        return 0
      fi
      # Its server is gone but the agent stayed: ask the agent to end too.
      if [ -n "$JOB_PID" ] && [ -z "$MCP_CHILD" ] && [ "$tries" = 15 ]; then
        run launchctl kill SIGTERM "$DOMAIN/$mcp_agent" || true
      fi
      # Down and not restarted by launchd: start it. Without -k this never kills.
      if [ -z "$JOB_PID" ] && [ "$tries" = 45 ]; then
        run launchctl kickstart "$DOMAIN/$mcp_agent" || true
      fi
    fi
    tries=$((tries + 1))
    sleep 1
  done
  WHY="$mcp_agent did not come back with the $want app"
  return 1
}

# Asks, never kills: the agent gets to close its server, and the server to finish
# its open calls. `kickstart -k` would cut both off.
restart_mcp() {
  local want="$1" child file tries=0
  if [ -z "$mcp_agent" ]; then echo "    none named with --mcp-agent"; return 0; fi
  mcp_child || return 1
  child="$MCP_CHILD" file="$MCP_FILE"
  if [ "$file" = "$want" ]; then echo "    it already serves the $want app"; return 0; fi
  if [ "$JOB" = "absent" ]; then WHY="$mcp_agent is not loaded"; return 1; fi
  if [ "$file" = "rust" ]; then
    # The Rust server ends by itself once no renewal is under way, which can take
    # longer than its parent would wait. So it goes first, and the parent follows.
    run env kill -TERM "$child" || true
    while [ "$apply" = 1 ] && [ "$tries" -lt 180 ]; do
      if mcp_child && [ "$MCP_CHILD" != "$child" ]; then break; fi
      tries=$((tries + 1))
      sleep 1
    done
    if [ "$tries" -ge 180 ]; then WHY="the Rust MCP server did not end"; return 1; fi
  elif [ -n "$JOB_PID" ]; then
    if [ "$want" = "rust" ]; then seats_not_due "$SPARE_MCP" || return 1; fi
    run launchctl kill SIGTERM "$DOMAIN/$mcp_agent" || true
  fi
  [ "$apply" = 1 ] || { echo "    would start it if launchd does not, and check which app it serves"; return 0; }
  mcp_serves "$want" "$child"
}

mtime() { stat -f %m "$1" 2>/dev/null || echo 0; }
saved() { cat "$STATE/$1"; }
# What was done and when, for a person reading a switch that stopped half way. The
# way back looks at the Mac itself, not at this list.
journal() { if [ "$apply" = 1 ]; then echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) $*" >> "$STATE/journal"; fi; }

# ---- the way back ----------------------------------------------------------
# Every step looks at what is there, so a second run picks up where one stopped.
# The Swift app is proven live before anything else is put back.
if [ "$direction" = "back" ]; then
  [ -f "$STATE/link" ] || fail "no saved state in $STATE: there is no switch to undo"
  old_target="$(saved link)"
  old_agent="$(saved old-agent)"
  mcp_agent="$(saved mcp-agent)"
  mcp_health="$(saved mcp-health)"
  [ -x "$SWIFT_BIN" ] || fail "no Swift app at $APPS/Tower.app to go back to"
  if [ ! -f "$AGENTS/$old_agent.plist" ]; then
    step "put back the Swift app's LaunchAgent file"
    run cp -p "$STATE/old-agent.plist" "$AGENTS/$old_agent.plist"
  fi

  if alone "$old_agent" "$SWIFT_BIN" "$RUST_LABEL" "$RUST_BIN"; then
    step "the Swift app already runs, alone"
  else
    step "stop the Rust app (it ends between seat renewals, up to three minutes)"
    stop_app "$RUST_LABEL" "$RUST_BIN" || fail "$WHY. Nothing else was put back; run this again"
    journal "back: the Rust app is stopped"

    step "start the Swift app, now and at every login"
    ok=1
    app_state "$old_agent" "$SWIFT_BIN" || ok=0
    if [ "$ok" = 1 ] && [ "$APP" = "stopped" ]; then
      # Loaded without a process: start from a clean slate.
      if [ "$JOB" = "loaded" ]; then run launchctl bootout "$DOMAIN/$old_agent" || true; fi
      start_app "$old_agent" || ok=0
    fi
    if [ "$ok" = 1 ]; then proven_alone "$old_agent" "$SWIFT_BIN" "$RUST_LABEL" "$RUST_BIN" || ok=0; fi
    if [ "$ok" != 1 ]; then
      first="$WHY"
      # Never stop a Swift app that may be up: it could be renewing a seat.
      if ! app_state "$old_agent" "$SWIFT_BIN" || [ "$APP" = "running" ]; then
        fail "the Swift app may be running, but this could not be proven: $first. It was left alone; run --back --apply again"
      fi
      echo "The Swift app did not come up: $first" >&2
      echo "Starting the Rust app again, so that one of them runs." >&2
      if stop_app "$old_agent" "$SWIFT_BIN" && run launchctl disable "$DOMAIN/$old_agent" &&
        start_app "$RUST_LABEL" && proven_alone "$RUST_LABEL" "$RUST_BIN" "$old_agent" "$SWIFT_BIN"; then
        journal "back: stopped, the Swift app did not start; the Rust app runs"
        fail "still on the Rust app. Nothing was put back; run --back --apply again when Tower.app starts"
      fi
      fail "NO TOWER RUNS FOR SURE: $WHY. Open one by hand: $APPS/Tower.app or $APPS/Tower-rs.app. The saved state is in $STATE"
    fi
    journal "back: the Swift app runs, alone"
  fi

  step "point $LINK back at $old_target"
  run ln -sfn "$old_target" "$LINK"
  journal "back: the link points at the Swift app"

  step "restart the shared MCP server"
  restart_mcp swift || fail "$WHY. The Swift app runs; run --back --apply again for the rest"
  journal "back: the MCP server is done"

  step "put back the Rust app that was there before, if any"
  if [ "$(saved had-rust-app)" = "yes" ]; then
    # No saved copy means it was never moved away, or is back already.
    if [ -d "$STATE/Tower-rs.app" ]; then
      if [ -d "$APPS/Tower-rs.app" ]; then run mv "$APPS/Tower-rs.app" "$STATE/undone-Tower-rs.app"; fi
      run mv "$STATE/Tower-rs.app" "$APPS/Tower-rs.app"
    fi
  elif [ -d "$APPS/Tower-rs.app" ]; then
    run mv "$APPS/Tower-rs.app" "$STATE/undone-Tower-rs.app"
  fi
  journal "back: the earlier Rust app is in place"

  step "put back each app's start at login as it was"
  if [ -f "$STATE/rust-agent.plist" ]; then
    run cp -p "$STATE/rust-agent.plist" "$AGENTS/$RUST_LABEL.plist"
  else
    run rm -f "$AGENTS/$RUST_LABEL.plist"
  fi
  if [ "$(saved rust-enabled)" = "disabled" ]; then run launchctl disable "$DOMAIN/$RUST_LABEL"; fi
  if [ "$(saved old-enabled)" = "disabled" ]; then run launchctl disable "$DOMAIN/$old_agent"; fi

  step "keep the saved state under another name"
  journal "back: done"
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
[ -n "$old_agent" ] || fail "--old-agent <label> is missing: the LaunchAgent in $AGENTS that starts Tower.app"
[ "$old_agent" != "$RUST_LABEL" ] || fail "--old-agent names the Rust app's own agent"

given="$app"
app="$(cd "$given" 2>/dev/null && pwd -P)" || fail "no app at $given; build it with rust/scripts/build-app-rs.sh"
app_bin="$app/Contents/MacOS/tower-rs"
step "check the new build, against an invented store: $app"
[ -x "$app_bin" ] || fail "no app at $app; build it with rust/scripts/build-app-rs.sh"
[ "$app_bin" != "$RUST_BIN" ] || fail "--app is the installed app itself; name the new build"
codesign --verify --deep --strict "$app" || fail "$app does not verify"
tmp="${TMPDIR:-/tmp}"
SCRATCH="$(cd "$(mktemp -d "${tmp%/}/tower-check.XXXXXX")" && pwd -P)"
cp "$ROOT/rust/tests/fixtures/demo-store/"*.json "$SCRATCH/"
printf '%s\n' "$ACCOUNTS_CALL" | demo mcp 2>/dev/null | answers_accounts || fail "$app does not answer tower_accounts"
verbs="$(demo no-such-verb 2>&1 || true)"
case "$verbs" in
  *swift-renewal-idle*switch-final*) ;;
  *) fail "$app is too old: it cannot tell when the Swift app is safe to stop" ;;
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
[ -f "$AGENTS/$old_agent.plist" ] || fail "no LaunchAgent $old_agent: --back could not start the Swift app"
grep -qF "<string>$SWIFT_BIN</string>" "$AGENTS/$old_agent.plist" ||
  fail "$old_agent does not start $SWIFT_BIN"
[ ! -e "$STATE" ] || fail "$STATE exists: a switch is already in place; undo it with --back --apply"
if [ -n "$mcp_agent" ]; then
  [ -f "$AGENTS/$mcp_agent.plist" ] || fail "no LaunchAgent $mcp_agent"
  grep -qF "$LINK" "$AGENTS/$mcp_agent.plist" ||
    fail "$mcp_agent does not start $LINK, so moving the link would not move it"
fi
enabled_state "$old_agent" || fail "$WHY"
old_enabled="$ENABLED"
enabled_state "$RUST_LABEL" || fail "$WHY"
rust_enabled="$ENABLED"
echo "    yes"

step "check that the Swift app, and only it, runs"
alone "$old_agent" "$SWIFT_BIN" "$RUST_LABEL" "$RUST_BIN" || fail "$WHY"
if [ -n "$mcp_agent" ]; then
  mcp_child || fail "$WHY"
  [ "$MCP_FILE" = "swift" ] || fail "$mcp_agent does not serve the Swift app right now"
fi
echo "    yes"

risk
# Asked before anything is changed, and again right before the stop.
step "check that this is a good moment"
seats_not_due "$SPARE_APP" || fail "$WHY"

# ---- the switch ------------------------------------------------------------
undo() {
  local code=$?
  trap - EXIT
  cleanup
  [ "$code" -ne 0 ] || return 0
  echo "A step failed; undoing the switch." >&2
  /bin/bash "$SELF" --back --apply >&2 ||
    echo "The undo stopped too; what it says above is where things are. What it needs is in $STATE" >&2
  exit "$code"
}

step "save what the way back needs in $STATE"
if [ "$apply" = 1 ]; then
  # Built aside: a state directory is either whole or not there.
  new="$STATE.new"
  rm -rf "$new"
  mkdir -p "$new"
  printf '%s' "$old_target" > "$new/link"
  printf '%s' "$old_agent" > "$new/old-agent"
  printf '%s' "$mcp_agent" > "$new/mcp-agent"
  printf '%s' "$mcp_health" > "$new/mcp-health"
  printf '%s' "$old_enabled" > "$new/old-enabled"
  printf '%s' "$rust_enabled" > "$new/rust-enabled"
  if [ -d "$APPS/Tower-rs.app" ]; then printf yes > "$new/had-rust-app"; else printf no > "$new/had-rust-app"; fi
  cp -p "$AGENTS/$old_agent.plist" "$new/old-agent.plist"
  if [ -f "$AGENTS/$RUST_LABEL.plist" ]; then cp -p "$AGENTS/$RUST_LABEL.plist" "$new/rust-agent.plist"; fi
  for f in accounts.json active-seat.json; do
    if [ -f "$SUPPORT/$f" ]; then cp -p "$SUPPORT/$f" "$new/$f"; fi
  done
  mv "$new" "$STATE"
  trap undo EXIT
  journal "switch: state saved"
else
  echo "    would save: where $LINK points ($old_target), both LaunchAgent files and"
  echo "    whether they are enabled, the agents' names, a copy of the store"
fi

step "install the new Tower-rs.app (an older one moves into the saved state)"
run ditto "$app" "$STATE/incoming-Tower-rs.app"
if [ -d "$APPS/Tower-rs.app" ]; then run mv "$APPS/Tower-rs.app" "$STATE/Tower-rs.app"; fi
run mv "$STATE/incoming-Tower-rs.app" "$APPS/Tower-rs.app"
run "$RUST_BIN" login-item on
journal "switch: the new app is installed"

step "stop the Swift app and keep it from starting at login (nothing of it is removed)"
seats_not_due "$SPARE_APP" || fail "$WHY"
stop_app "$old_agent" "$SWIFT_BIN" || fail "$WHY"
run launchctl disable "$DOMAIN/$old_agent"
journal "switch: the Swift app is stopped"

before="$(mtime "$MIRROR")"
step "start the Rust app, now and at every login"
start_app "$RUST_LABEL" || fail "$WHY"
proven_alone "$RUST_LABEL" "$RUST_BIN" "$old_agent" "$SWIFT_BIN" || fail "$WHY"
journal "switch: the Rust app runs, alone"

step "point $LINK at it (now: $old_target)"
run ln -sfn "$RUST_BIN" "$LINK"
journal "switch: the link points at the Rust app"

step "restart the shared MCP server"
restart_mcp rust || fail "$WHY"
journal "switch: the MCP server is done"

step "check that tower answers and that the Rust app writes $MIRROR"
if [ "$apply" != 1 ]; then
  echo "    would wait up to ${wait_s}s, and undo everything above if it does not"
  echo
  echo "Dry run: nothing was changed. Add --apply to switch."
  exit 0
fi
printf '%s\n' "$ACCOUNTS_CALL" | "$LINK" mcp 2>/dev/null | answers_accounts || fail "$LINK does not answer tower_accounts"
waited=0
while [ "$(mtime "$MIRROR")" -le "$before" ]; do
  [ "$waited" -lt "$wait_s" ] || fail "no new $MIRROR after ${wait_s}s"
  sleep 1
  waited=$((waited + 1))
done
alone "$RUST_LABEL" "$RUST_BIN" "$old_agent" "$SWIFT_BIN" || fail "$WHY"
journal "switch: done"
trap cleanup EXIT

cat <<EOF

The Rust app is the only Tower in the menu bar. The Swift app and its seats are
untouched. A session that started its own \`tower mcp\` before this keeps the Swift
one until that session ends.

Two steps are yours:
  1. Open the panel, press Re-trust, and choose Allow when macOS asks, NOT Always
     Allow: that changes the Swift app's own Keychain item, and the Swift app then
     ignores it. This copies the remembered seats.
  2. When you are sure you will not go back: tower switch-final
     Until then a copied seat is read only while its current token lasts, a few
     hours, and its row says so. After it, the Swift app needs a sign-in per seat.

The way back: rust/scripts/switch-to-rust.sh --back --apply
EOF
