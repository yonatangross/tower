#!/bin/bash
# Runs switch-to-rust.sh, its dry run, its way back and its failures in a scratch
# home where launchctl, ps, lsof, kill, sleep and the Swift app are invented. It
# starts no app, signals no process, reads no Keychain item and touches nothing of
# this user's.
#
#   rust/scripts/test-switch.sh [Tower-rs.app]    (default: dist/Tower-rs.app)
#
# The checks are quoted on purpose: check() evaluates them.
# shellcheck disable=SC1091,SC2016,SC2034
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP="${1:-$ROOT/dist/Tower-rs.app}"
SWITCH="$ROOT/rust/scripts/switch-to-rust.sh"
[ -d "$APP" ] || { echo "no app at $APP; run rust/scripts/package-release.sh" >&2; exit 2; }
APP="$(cd "$APP" && pwd -P)"

tmp="${TMPDIR:-/tmp}"
T="$(cd "$(mktemp -d "${tmp%/}/tower-switch.XXXXXX")" && pwd -P)"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" FAKE="$T/fake"
export TMPDIR="$T/tmp/" # with a slash at the end, as macOS sets it
unset CLAUDE_CONFIG_DIR
SUPPORT="$HOME/Library/Application Support/Tower"
STATE="$SUPPORT/switch-to-rust"
export SEAT_LOCK="$SUPPORT/.seat-keychain.lock"
export LINK="$HOME/.local/bin/tower"
AGENTS="$HOME/Library/LaunchAgents"
export SWIFT="$HOME/Applications/Tower.app/Contents/MacOS/Tower"
export RUST="$HOME/Applications/Tower-rs.app/Contents/MacOS/tower-rs"
export OLD_LABEL="example.old-tower" RUST_LABEL="ai.yonyon.tower.rs" MCP_LABEL="example.shared-mcp"
mkdir -p "$TMPDIR" "$HOME/.local/bin" "$HOME/.claude" "$AGENTS" "$SUPPORT" "$FAKE/bin" "$FAKE/loaded" \
  "$FAKE/procs" "${SWIFT%/*}" "${RUST%/*}"

# ---- an invented Mac ---------------------------------------------------------
# loaded/<label> holds a job's pid; procs/<pid> holds "ppid uid file|command".
cat > "$FAKE/lib" <<'EOF'
note() {
  local lock=free
  lockf -k -s -t 0 "$SEAT_LOCK" true || lock=held
  echo "$* [$lock]" >> "$FAKE/calls"
}
spawn() { # ppid, file, command: prints the new pid
  local n
  n=$(($(cat "$FAKE/next") + 1))
  echo "$n" > "$FAKE/next"
  echo "$1 $(id -u) $2|$3" > "$FAKE/procs/$n"
  echo "$n"
}
start_job() {
  local pid=""
  case "$1" in
    "$OLD_LABEL") [ -e "$FAKE/swift-broken" ] || pid="$(spawn 1 "$SWIFT" "$SWIFT")" ;;
    "$RUST_LABEL")
      if [ ! -e "$FAKE/rust-broken" ]; then
        pid="$(spawn 1 "$RUST" "$RUST ui")"
        [ -e "$FAKE/no-mirror" ] || touch -t 203001010000 "$HOME/.claude/quota-cache.json"
      fi ;;
    "$MCP_LABEL")
      pid="$(spawn 1 /invented/node "node share.mjs")"
      spawn "$pid" "$(readlink "$LINK")" "$LINK mcp" > /dev/null ;;
  esac
  echo "$pid" > "$FAKE/loaded/$1"
}
end_job() {
  local pid f
  pid="$(cat "$FAKE/loaded/$1")"
  [ -n "$pid" ] || return 0
  rm -f "$FAKE/procs/$pid"
  for f in "$FAKE/procs/"*; do
    if [ -e "$f" ] && grep -q "^$pid " "$f"; then rm "$f"; fi
  done
}
EOF
cat > "$FAKE/bin/launchctl" <<'EOF'
#!/bin/bash
. "$FAKE/lib"
[ ! -e "$FAKE/launchctl-broken" ] || exit 5
label="${2##*/}"
case "$1" in
  print)
    [ ! -e "$FAKE/print-broken" ] || exit 5
    [ -e "$FAKE/loaded/$label" ] || exit 113
    pid="$(cat "$FAKE/loaded/$label")"
    printf '%s = {\n\tstate = x\n' "$2"
    [ -z "$pid" ] || printf '\tpid = %s\n' "$pid"
    printf '}\n'
    exit 0 ;;
  print-disabled)
    printf '\tdisabled services = {\n'
    cat "$FAKE/disabled"
    printf '\t}\n'
    exit 0 ;;
esac
note "$*"
case "$1" in
  bootout) end_job "$label"; rm "$FAKE/loaded/$label" ;;
  bootstrap)
    label="$(basename "$3" .plist)"
    ! grep -qF "\"$label\" => disabled" "$FAKE/disabled" || exit 119
    start_job "$label" ;;
  enable|disable)
    grep -vF "\"$label\"" "$FAKE/disabled" > "$FAKE/disabled.new" || true
    printf '\t\t"%s" => %sd\n' "$label" "$1" >> "$FAKE/disabled.new"
    mv "$FAKE/disabled.new" "$FAKE/disabled" ;;
  kill) # only the shared server gets this; launchd keeps it alive
    label="${3##*/}"
    end_job "$label"
    if [ -e "$FAKE/mcp-stays-down" ]; then : > "$FAKE/loaded/$label"; else start_job "$label"; fi ;;
  kickstart) start_job "$label" ;;
esac
EOF
cat > "$FAKE/bin/kill" <<'EOF'
#!/bin/bash
. "$FAKE/lib"
note "kill $* $(cut -d'|' -f1 "$FAKE/procs/$2" | cut -d' ' -f3-)"
rm "$FAKE/procs/$2"
end_job "$MCP_LABEL"
start_job "$MCP_LABEL"
EOF
cat > "$FAKE/bin/ps" <<'EOF'
#!/bin/bash
[ ! -e "$FAKE/ps-broken" ] || exit 1
echo "    1     0     0 /sbin/launchd"
for f in "$FAKE/procs/"*; do
  [ -e "$f" ] || continue
  IFS='|' read -r left cmd < "$f"
  read -r ppid uid file <<<"$left"
  printf '%5s %5s %5s %s\n' "$(basename "$f")" "$ppid" "$uid" "$cmd"
done
EOF
cat > "$FAKE/bin/lsof" <<'EOF'
#!/bin/bash
[ ! -e "$FAKE/lsof-broken" ] || exit 1
[ "$1 $2 $4 $5 $6" = "-a -p -d txt -Fn" ] && [ -e "$FAKE/procs/$3" ] || exit 1
IFS='|' read -r left cmd < "$FAKE/procs/$3"
read -r ppid uid file <<<"$left"
printf 'p%s\nftxt\nn%s\nftxt\nn/usr/lib/dyld\n' "$3" "$file"
EOF
printf '#!/bin/bash\n' > "$FAKE/bin/sleep"
# The Swift app: answers tower_seats from a file, with times relative to now. Each
# answer after the first can come from another file.
cat > "$SWIFT" <<'EOF'
#!/bin/bash
. "$FAKE/lib"
[ "${1:-}" = mcp ] || exit 9
grep -q tower_seats || exit 9
note "asked about seats"
[ ! -e "$FAKE/swift-silent" ] || exit 1
n=$(($(cat "$FAKE/asked") + 1))
echo "$n" > "$FAKE/asked"
due="$(cat "$FAKE/due-$n" 2>/dev/null || cat "$FAKE/due")"
at() { date -u -v"$1" +%Y-%m-%dT%H:%M:%S.000Z; }
echo '{"jsonrpc":"2.0","id":1,"result":{}}'
printf '{"jsonrpc":"2.0","id":2,"result":{"structuredContent":{"generatedAt":"%s","retentionEnabled":true,"unreadable":[],"retained":[{"email":"seat@example.com","hasRefreshToken":true,"decision":"fresh","dueAt":"%s"}]}}}\n' \
  "$(at "$(cat "$FAKE/answer-age")")" "$(at "$due")"
EOF
chmod +x "$FAKE/bin/"* "$SWIFT"
export PATH="$FAKE/bin:$PATH"

# ---- checks --------------------------------------------------------------------
# Every file with its content, every link, what runs and what starts at login.
snapshot() {
  (
    cd "$HOME"
    find . -type f ! -path '*/switch-to-rust.undone-*' -exec shasum {} + | sort -k2
    find . -type l -exec stat -f '%N -> %Y' {} +
    ls "$FAKE/loaded"
    cut -d' ' -f3- "$FAKE/procs/"* | sort
    grep -F "=> disabled" "$FAKE/disabled" || true
  )
}
check() {
  if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1" >&2; exit 1; fi
}
called() { grep -qE -- "$1" "$FAKE/calls"; }
line_of() { grep -nE -- "$1" "$FAKE/calls" | head -n 1 | cut -d: -f1; }
before_each() { # the line right before every match of $1 matches $2
  awk -v want="$1" -v prev="$2" '$0 ~ want { n++; if (last !~ prev) bad = 1 } { last = $0 } END { exit !(n && !bad) }' "$FAKE/calls"
}
unchanged() { snapshot > "$T/now"; diff "$T/before" "$T/now"; }
still_switched() { # but for the journal, which notes the try
  snapshot | grep -v switch-to-rust/journal > "$T/now"
  grep -v switch-to-rust/journal "$T/switched" > "$T/wanted"
  diff "$T/wanted" "$T/now"
}
switch() { /bin/bash "$SWITCH" "$@"; }
args=(--app "$APP" --old-agent "$OLD_LABEL" --mcp-agent "$MCP_LABEL" --wait 2)

# The Mac before a switch: the Swift app runs, and an older Rust build lies there.
# $1 = "bare": no Rust app was ever here.
fresh() {
  chmod -R u+w "$HOME/Applications/Tower-rs.app" 2>/dev/null || true
  rm -rf "$HOME/Applications/Tower-rs.app" "$SUPPORT" "$FAKE/loaded" "$FAKE/procs" "$AGENTS/$RUST_LABEL.plist"
  rm -f "$FAKE/"*-broken "$FAKE/swift-silent" "$FAKE/no-mirror" "$FAKE/mcp-stays-down" "$FAKE/due-"* "$LINK"
  mkdir -p "$SUPPORT" "$FAKE/loaded" "$FAKE/procs"
  if [ "${1:-}" != bare ]; then
    mkdir -p "${RUST%/*}"
    echo "older rust build" > "$RUST"
    echo "<plist>older</plist>" > "$AGENTS/$RUST_LABEL.plist"
  fi
  cp "$ROOT/rust/tests/fixtures/demo-store/"*.json "$SUPPORT/"
  cp "$SUPPORT/accounts.json" "$HOME/.claude/quota-cache.json"
  : > "$SEAT_LOCK"
  echo "<string>$SWIFT</string>" > "$AGENTS/$OLD_LABEL.plist"
  echo "<string>$LINK</string>" > "$AGENTS/$MCP_LABEL.plist"
  ln -s "$SWIFT" "$LINK"
  echo 500 > "$FAKE/next"
  echo 0 > "$FAKE/asked"
  echo "+60M" > "$FAKE/due"
  echo "-1S" > "$FAKE/answer-age"
  printf '\t\t"%s" => disabled\n' "$RUST_LABEL" > "$FAKE/disabled"
  # A session's own server: not the shared one, and never to be signalled.
  (. "$FAKE/lib"; start_job "$OLD_LABEL"; start_job "$MCP_LABEL"; spawn 1 "$SWIFT" "$LINK mcp" > /dev/null)
  : > "$FAKE/calls"
  snapshot > "$T/before"
}
refuses() { # what, the reason it must print
  check "$1 refuses the switch" '! switch --apply "${args[@]}" > "$T/out" 2>&1'
  check "  and says why" 'grep -q "'"$2"'" "$T/out"'
  check "  and nothing changed, nothing was stopped" 'unchanged && ! called "^(bootout|disable|enable|bootstrap|kill|kickstart)"'
}

# ---- dry run ---------------------------------------------------------------
fresh
switch "${args[@]}" > "$T/dry.txt"
check "a run without --apply changes nothing" unchanged
check "and asks neither launchctl nor the Swift app to do anything" '[ ! -s "$FAKE/calls" ]'
for words in "launchctl bootout" "launchctl disable" "ditto" "ln -sfn" "login-item on" "launchctl bootstrap" "launchctl kill SIGTERM"; do
  check "it prints: $words" 'grep -q "would run: .*$words" "$T/dry.txt"'
done
check "it prints the risk that is left" 'grep -q "costs one sign-in for that seat" "$T/dry.txt"'
check "it never kills a server outright" '! grep -q "kickstart -k" "$T/dry.txt"'
check "it leaves nothing in TMPDIR" '[ -z "$(ls "$TMPDIR")" ]'

# A build that writes down which data it is run against.
SPY="$T/spy/Tower-rs.app"
mkdir -p "$SPY/Contents/MacOS" "$T/spy/bin"
cat > "$SPY/Contents/MacOS/tower-rs" <<EOF
#!/bin/bash
echo "demo=\${TOWER_DEMO:-} dir=\${TOWER_SUPPORT_DIR:-}" >> "$T/spy/runs"
exec "$APP/Contents/MacOS/tower-rs" "\$@"
EOF
printf '#!/bin/bash\n' > "$T/spy/bin/codesign"
chmod +x "$SPY/Contents/MacOS/tower-rs" "$T/spy/bin/codesign"
PATH="$T/spy/bin:$PATH" switch "${args[@]}" --app "$SPY" > /dev/null
check "a dry run runs the new build" '[ -s "$T/spy/runs" ]'
check "and only against an invented store" '! grep -v "^demo=1 dir=$T/tmp/tower-check\.[A-Za-z0-9]*$" "$T/spy/runs"'

check "without --old-agent it refuses" '! switch --app "$APP" > "$T/out" 2>&1 && grep -q "old-agent <label> is missing" "$T/out"'
check "with an agent that does not start Tower.app it refuses" '! switch --app "$APP" --old-agent "$MCP_LABEL" > "$T/out" 2>&1 && grep -q "does not start" "$T/out"'

# ---- not a good moment ---------------------------------------------------------
echo "+14M" > "$FAKE/due"
refuses "a seat due in 14 minutes" "try again in about 2[45] minutes"
check "  and no seat is named" '! grep -q "@" "$T/out"'
echo "-5M" > "$FAKE/due"
refuses "a seat that is due" "try again in about 10 minutes"
fresh
echo "-5M" > "$FAKE/answer-age"
refuses "an old answer" "not from now"
fresh
touch "$FAKE/swift-silent"
refuses "a Swift app that does not answer" "did not answer tower_seats"

# ---- when it cannot tell, it refuses ---------------------------------------------
for tool in launchctl ps lsof; do
  fresh
  touch "$FAKE/$tool-broken"
  refuses "a failing $tool" "$tool could not"
done
fresh
touch "$FAKE/print-broken"
refuses "a job launchctl cannot look up" "could not look up $OLD_LABEL"
fresh
(. "$FAKE/lib"; spawn 1 "$SWIFT" "$SWIFT" > /dev/null)
snapshot > "$T/before"
refuses "a second Swift app started by hand" "outside its LaunchAgent"
fresh
(. "$FAKE/lib"; spawn 1 /elsewhere/Tower.app/Contents/MacOS/Tower /elsewhere/Tower.app/Contents/MacOS/Tower > /dev/null)
snapshot > "$T/before"
refuses "a Tower from another folder" "another copy of Tower runs"
fresh
sed -i '' "s#^1 $(id -u) $SWIFT|$SWIFT\$#1 $(id -u) /bin/cat|$SWIFT#" "$FAKE/procs/"*
snapshot > "$T/before"
refuses "a process that only says it is Tower" "runs another file"
fresh
for f in "$FAKE/procs/"*; do sed -i '' "s#^1 $(id -u) $SWIFT|$SWIFT\$#1 1 $SWIFT|$SWIFT#" "$f"; done
snapshot > "$T/before"
refuses "another user's Tower" "runs something other than"

# ---- the switch --------------------------------------------------------------
fresh
shasum "$SWIFT" "$AGENTS/$OLD_LABEL.plist" > "$T/swift.sums"
switch --apply "${args[@]}" > "$T/apply.txt"
check "tower points at the Rust app" '[ "$(readlink "$LINK")" = "$RUST" ]'
check "the new build is installed" 'cmp -s "$APP/Contents/MacOS/tower-rs" "$RUST"'
check "only the Rust app and the shared server are loaded" '[ "$(ls "$FAKE/loaded" | xargs)" = "$RUST_LABEL $MCP_LABEL" ]'
check "the Swift app and its LaunchAgent file are intact" 'shasum -c "$T/swift.sums" > /dev/null'
check "the Swift app stays off at login" 'grep -q "\"$OLD_LABEL\" => disabled" "$FAKE/disabled"'
check "its seats were asked about right before it was stopped" 'before_each "^bootout .*/$OLD_LABEL " "^asked about seats"'
check "and again right before the shared server was" 'before_each "^kill SIGTERM .*/$MCP_LABEL " "^asked about seats"'
check "nobody held the seat lock at any step" '! called "\[held\]"'
check "the Swift app stopped before the Rust app started" '[ "$(line_of "^bootout .*$OLD_LABEL")" -lt "$(line_of "^bootstrap .*$RUST_LABEL")" ]'
check "the shared server runs the Rust app" 'grep -q "$RUST|$LINK mcp" "$FAKE/procs/"*'
check "a session's own server was left alone" 'grep -q "^1 .* $SWIFT|$LINK mcp" "$FAKE/procs/"*'
check "start at login names the installed app" 'grep -qF "$RUST" "$AGENTS/$RUST_LABEL.plist"'
check "it printed the risk before the first change" '[ "$(grep -n "RISK THAT IS LEFT" "$T/apply.txt" | cut -d: -f1)" -lt "$(grep -n "    run:" "$T/apply.txt" | head -n 1 | cut -d: -f1)" ]'
check "it leaves switch-final to the user" 'grep -q "tower switch-final" "$T/apply.txt"'
check "a second switch is refused" '! switch --apply "${args[@]}" > /dev/null 2>&1'

# ---- the way back --------------------------------------------------------------
snapshot > "$T/switched"
: > "$FAKE/calls"
switch --back > "$T/back-dry.txt"
snapshot > "$T/now"
check "--back without --apply changes nothing" 'diff "$T/switched" "$T/now" && [ ! -s "$FAKE/calls" ]'

touch "$FAKE/swift-broken"
check "a Swift app that does not start fails the way back" '! switch --back --apply > "$T/out" 2>&1'
check "  it says the Rust app still runs" 'grep -q "still on the Rust app" "$T/out"'
check "  and everything is as it was after the switch" still_switched
check "  a second try that fails leaves it the same" '! switch --back --apply > /dev/null 2>&1 && still_switched'
rm "$FAKE/swift-broken"

touch "$FAKE/lsof-broken"
: > "$FAKE/calls"
check "a lookup error stops the way back before any stop" '! switch --back --apply > /dev/null 2>&1 && [ ! -s "$FAKE/calls" ]'
rm "$FAKE/lsof-broken"

: > "$FAKE/calls"
switch --back --apply > "$T/back.txt"
check "then --back --apply restores every file, link, app and start at login" unchanged
check "the Rust server was asked to end by itself" 'called "^kill -TERM [0-9]+ $RUST "'
check "the Swift app was started before the link and server moved" '[ "$(line_of "^bootstrap .*$OLD_LABEL")" -lt "$(line_of "^kill -TERM")" ]'
check "a further way back is refused" '! switch --back --apply > /dev/null 2>&1'

# The way back stops after the older Rust app is in place again: running it once
# more must not move that app away.
fresh
switch --apply "${args[@]}" > /dev/null
mkdir "$T/stop"
printf '#!/bin/bash\ncase "$*" in *"/rust-agent.plist "*) exit 1 ;; esac\nexec /bin/cp "$@"\n' > "$T/stop/cp"
chmod +x "$T/stop/cp"
check "a way back that stops late fails" '! PATH="$T/stop:$PATH" switch --back --apply > /dev/null 2>&1 && [ -d "$STATE" ]'
check "  the older Rust app is already back" 'grep -q "older rust build" "$RUST"'
switch --back --apply > /dev/null
check "  and running it again finishes without moving it away" unchanged

fresh bare
switch --apply "${args[@]}" > /dev/null
switch --back --apply > /dev/null
check "on a Mac that never had the Rust app, the way back leaves none" unchanged

# ---- a switch that fails half way -----------------------------------------------
undone() { # what, the reason it must print
  check "$1 fails the switch" '! switch --apply "${args[@]}" > "$T/out" 2>&1'
  check "  for that reason" 'grep -q "'"$2"'" "$T/out"'
  check "  and it undid itself: the Swift app runs, all is as before" unchanged
}
fresh
touch "$FAKE/no-mirror"
undone "a Rust app that writes no quota mirror" "no new .*quota-cache.json"
fresh
touch "$FAKE/rust-broken"
undone "a Rust app that does not start" "is not running"
fresh
echo "-1M" > "$FAKE/due-2"
undone "a seat that falls due before the Swift app is stopped" "due for renewal"
check "  and the Swift app was never stopped" '! called "^bootout .*/$OLD_LABEL "'
fresh
echo "+9M" > "$FAKE/due-3"
undone "a seat that falls due before the shared server is stopped" "due for renewal"
check "  and that server was never signalled" '! called "^kill "'

fresh
touch "$FAKE/mcp-stays-down"
switch --apply "${args[@]}" > /dev/null
check "a shared server launchd leaves down is started, never killed" 'called "^kickstart .*/$MCP_LABEL " && ! called "kickstart -k"'

echo "switch test: all passed"
