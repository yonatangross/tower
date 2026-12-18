#!/bin/bash
# Runs switch-to-rust.sh in a scratch home where launchctl, sleep and the Swift app
# are invented. It starts no app, reads no Keychain item and touches nothing of
# this user's. A running app is a stand-in process that holds the app's lock files.
#
#   rust/scripts/test-switch.sh [Tower-rs.app]    (default: dist/Tower-rs.app)
#
# The checks are quoted on purpose: check() evaluates them.
# shellcheck disable=SC2016,SC2034
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP="${1:-$ROOT/dist/Tower-rs.app}"
SWITCH="$ROOT/rust/scripts/switch-to-rust.sh"
[ -d "$APP" ] || { echo "no app at $APP; run rust/scripts/package-release.sh" >&2; exit 2; }
APP="$(cd "$APP" && pwd -P)"

tmp="${TMPDIR:-/tmp}"
T="$(cd "$(mktemp -d "${tmp%/}/tower-switch.XXXXXX")" && pwd -P)"
export HOME="$T/home" FAKE="$T/fake"
unset CLAUDE_CONFIG_DIR
export SUPPORT="$HOME/Library/Application Support/Tower" LINK="$HOME/.local/bin/tower"
AGENTS="$HOME/Library/LaunchAgents"
SWIFT="$HOME/Applications/Tower.app/Contents/MacOS/Tower"
RUST="$HOME/Applications/Tower-rs.app/Contents/MacOS/tower-rs"
export OLD="example.old-tower" NEW="ai.yonyon.tower.rs"
mkdir -p "$HOME/.local/bin" "$AGENTS" "$SUPPORT" "$FAKE/bin" "$FAKE/loaded" "${SWIFT%/*}"

quit_apps() { # as a person would, from the menu: the agent stays loaded
  local pid
  if [ -s "$FAKE/pid" ]; then
    pid="$(cat "$FAKE/pid")"
    kill "$pid" 2>/dev/null || true
    while kill -0 "$pid" 2>/dev/null; do /bin/sleep 0.05; done
  fi
  : > "$FAKE/pid"
}
trap 'quit_apps; rm -rf "$T"' EXIT

# Starts a stand-in that holds the given lock files, and returns once it does. Like
# the real apps it gives up when another holds one.
cat > "$FAKE/bin/hold" <<'EOF'
#!/bin/bash
rm -f "$FAKE/ready"
perl -MFcntl=:flock -e '
  my ($ready, @locks) = @ARGV; my @held;
  for (@locks) { open(my $f, ">>", $_) or exit 1; flock($f, LOCK_EX | LOCK_NB) or exit 0; push @held, $f }
  open(my $r, ">", $ready); close $r; select(undef, undef, undef, 120);
' "$FAKE/ready" "$@" > /dev/null 2>&1 &
pid=$!
for _ in $(seq 100); do
  if [ -e "$FAKE/ready" ]; then echo "$pid" > "$FAKE/pid"; exit 0; fi
  kill -0 "$pid" 2>/dev/null || exit 0
  /bin/sleep 0.05
done
EOF
cat > "$FAKE/bin/launchctl" <<'EOF'
#!/bin/bash
echo "$*" >> "$FAKE/calls"
label="${2##*/}"
launch() {
  [ ! -e "$FAKE/broken-$1" ] || return 0
  if [ "$1" = "$NEW" ]; then hold "$SUPPORT/.gui-instance-rs.lock" "$SUPPORT/.gui-instance.lock"
  else hold "$SUPPORT/.gui-instance.lock"; fi
}
set_state() {
  grep -vF "\"$1\"" "$FAKE/disabled" > "$FAKE/disabled.new" || true
  printf '\t\t"%s" => %sd\n' "$1" "$2" >> "$FAKE/disabled.new"
  mv "$FAKE/disabled.new" "$FAKE/disabled"
}
case "$1" in
  print-disabled) [ ! -e "$FAKE/mute" ] || exit 1; cat "$FAKE/disabled" ;;
  enable|disable) set_state "$label" "$1" ;;
  bootstrap)
    label="$(basename "$3" .plist)"
    [ -f "$3" ] && [ ! -e "$FAKE/loaded/$label" ] || exit 5
    ! grep -qF "\"$label\" => disabled" "$FAKE/disabled" || exit 5
    touch "$FAKE/loaded/$label"
    launch "$label" ;;
  kickstart) [ -e "$FAKE/loaded/$label" ] || exit 113; launch "$label" ;;
  *) echo "the script must not call: launchctl $*" >> "$FAKE/forbidden"; exit 1 ;;
esac
EOF
# No waiting. With `dies` there, the app ends during the second wait: it came up,
# and did not stay up.
cat > "$FAKE/bin/sleep" <<'EOF'
#!/bin/bash
[ -e "$FAKE/dies" ] || exit 0
echo x >> "$FAKE/dies"
[ "$(wc -l < "$FAKE/dies")" -eq 2 ] || exit 0
pid="$(cat "$FAKE/pid")"
kill "$pid"
while kill -0 "$pid" 2>/dev/null; do /bin/sleep 0.05; done
EOF
# The Swift app's answers, with times relative to now.
cat > "$SWIFT" <<'EOF'
#!/bin/bash
[ "${1:-}" = mcp ] || exit 9
cat > "$FAKE/asked"
[ ! -e "$FAKE/silent" ] || exit 1
at() { date -u -v"$1" +%Y-%m-%dT%H:%M:%S.000Z; }
printf '{"jsonrpc":"2.0","id":2,"result":{"structuredContent":{"generatedAt":"%s","retentionEnabled":true,"unreadable":[],"retained":[{"email":"seat@example.com","service":"svc","hasRefreshToken":true,"decision":"fresh","dueAt":"%s"}]}}}\n' \
  "$(at "$(cat "$FAKE/age")")" "$(at "$(cat "$FAKE/due")")"
grep -q '"id":3,.*"tower_accounts"' "$FAKE/asked" || exit 0
printf '{"jsonrpc":"2.0","id":3,"result":{"structuredContent":{"accounts":[{"provider":"claude","email":"%s","isActive":false,"needsLogin":false,"lastError":null}]}}}\n' \
  "$(cat "$FAKE/account")"
EOF
chmod +x "$FAKE/bin/"* "$SWIFT"
export PATH="$FAKE/bin:$PATH"

check() {
  if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1" >&2; cat "$T/out" >&2; exit 1; fi
}
switch() { /bin/bash "$SWITCH" "$@" > "$T/out" 2>&1; }
apply() { switch --apply --old-agent "$OLD" --mcp-agent example.shared-mcp --app "$APP"; }
back() { switch --back --old-agent "$OLD"; }
said() { grep -qF -- "$1" "$T/out"; }
snapshot() {
  (
    cd "$HOME"
    find . -type f -exec shasum {} + | sort -k2
    readlink "$LINK" || true
    ls "$FAKE/loaded"
    sort "$FAKE/disabled"
  )
}
refuses() { # what, the words it must say, the command
  local what="$1" words="$2"
  shift 2
  snapshot > "$T/before"
  check "$what: refused" '! '"$*"
  check "  and says why" 'said "'"$words"'"'
  snapshot > "$T/now"
  check "  and nothing changed" 'cmp "$T/before" "$T/now"'
}
on_rust() { [ "$(readlink "$LINK")" = "$RUST" ] && said "Proven: the rust app runs"; }
on_swift() { [ "$(readlink "$LINK")" = "$SWIFT" ] && said "Proven: the swift app runs"; }

# The Mac before a switch: Tower runs, an older Rust build lies there.
fresh() {
  quit_apps
  rm -rf "$HOME/Applications/Tower-rs.app"* "$FAKE/loaded" "$SUPPORT" "$AGENTS/$NEW.plist"
  rm -f "$FAKE/broken-"* "$FAKE/mute" "$FAKE/silent" "$FAKE/calls" "$FAKE/asked"
  mkdir -p "$FAKE/loaded" "$SUPPORT" "${RUST%/*}"
  echo "older build" > "$RUST"
  echo "<string>$SWIFT</string>" > "$AGENTS/$OLD.plist"
  ln -sfn "$SWIFT" "$LINK"
  printf '\t\t"%s" => disabled\n' "$NEW" > "$FAKE/disabled"
  echo "+60M" > "$FAKE/due"
  echo "-1S" > "$FAKE/age"
  echo "seat@example.com" > "$FAKE/account"
  touch "$FAKE/loaded/$OLD"
  launchctl kickstart "x/$OLD"
  : > "$FAKE/calls"
}

# ---- check -------------------------------------------------------------------
fresh
snapshot > "$T/before"
check "check says when it is a good moment" 'switch check --old-agent "$OLD" --app "$APP" && said "Good moment"'
check "  and the risk that is left" 'said "that one seat needs a new sign-in"'
check "  and what to do next" 'said "Now quit Tower from its menu" && said "--apply --old-agent $OLD"'
snapshot > "$T/now"
check "  and changes nothing" 'cmp "$T/before" "$T/now" && [ ! -s "$FAKE/calls" ]'
check "  nor the repository's invented store" '[ -z "$(git -C "$ROOT" status --short rust/tests/fixtures)" ]'
now=(switch check --app '"$APP"')
echo "+14M" > "$FAKE/due"
refuses "check, a seat due in 14 minutes" "are due for renewal now or soon; try again in about" "${now[@]}"
fresh; echo "-5M" > "$FAKE/age"
refuses "check, an old answer" "not from now" "${now[@]}"
fresh; echo "other@example.com" > "$FAKE/account"
refuses "check, a seat list that leaves an account out" "lists no seat for 1 of its 1 Claude accounts" "${now[@]}"
fresh; touch "$FAKE/silent"
refuses "check, a Swift app that does not answer" "did not answer tower_seats" "${now[@]}"

# ---- what --apply refuses ------------------------------------------------------
fresh
refuses "--apply while Tower runs" "Tower still runs" apply
quit_apps
refuses "--apply without --old-agent" "--old-agent <label> is missing" switch --apply --app '"$APP"'
refuses "--apply with an agent that does not start Tower.app" "is not a LaunchAgent that starts" switch --apply --old-agent example.other --app '"$APP"'
refuses "--apply without a build" "no app at" switch --apply --old-agent '"$OLD"' --app /nowhere
ln -sfn /bin/ls "$LINK"
refuses "--apply with a link to something else" "points at neither app" apply
rm "$LINK"; echo "a file" > "$LINK"
refuses "--apply with a file in place of the link" "is not a link" apply
rm "$LINK"; ln -s "$SWIFT" "$LINK"
rm -f "$SUPPORT/.gui-instance.lock"; mkdir "$SUPPORT/.gui-instance.lock"; touch "$SUPPORT/.gui-instance.lock/x"
refuses "--apply with a lock file it cannot read" "cannot tell whether Tower runs" apply
rm -rf "$SUPPORT/.gui-instance.lock"
refuses "two modes at once" "one of check, --apply, --back" switch --apply --back

# ---- the switch ------------------------------------------------------------------
fresh; quit_apps
shasum "$SWIFT" "$AGENTS/$OLD.plist" > "$T/swift.sums"
check "--apply moves this Mac to the Rust app and proves it" 'apply && on_rust'
check "  the new build is installed, the older one kept beside it" 'diff -rq "$APP" "${RUST%/Contents*}" && grep -rq "older build" "$HOME/Applications/Tower-rs.app.before-"*'
check "  Tower.app and its agent file are intact" 'shasum -c "$T/swift.sums" > /dev/null'
check "  it prints one command to restart the shared server" 'said "check && launchctl kill SIGTERM gui/$(id -u)/example.shared-mcp"'
snapshot > "$T/before"
check "--apply again changes nothing and proves it again" 'apply && on_rust && snapshot > "$T/now" && cmp "$T/before" "$T/now"'
check "check then no longer asks to quit Tower" 'switch check --app "$APP" && said "Good moment" && ! said "Now quit Tower"'

# ---- what it must not call done ----------------------------------------------------
touch "$FAKE/mute"
check "an unreadable start at login is not done" '! apply && ! said "Proven" && said "does not say what starts at login"'
rm "$FAKE/mute"
echo "another build" > "$HOME/Applications/Tower-rs.app/extra"
refuses "--apply over a running Rust app of another build" "another build of the Rust app runs" apply
rm "$HOME/Applications/Tower-rs.app/extra"
fresh; quit_apps
touch "$FAKE/broken-$NEW"
check "a Rust app that does not start is not done" '! apply && ! said "Proven" && said "the Rust app did not start"'
check "  and it prints the exact way back" 'said "To go back to the Swift app: $SWITCH --back --old-agent $OLD"'
check "  which works" 'back && on_swift'
fresh; quit_apps
: > "$FAKE/dies"
check "a Rust app that starts and then ends is not done" '! apply && ! said "Proven" && said "the rust app does not run" && said "$SWITCH --back --old-agent $OLD"'
rm "$FAKE/dies"
fresh; quit_apps
touch "$FAKE/broken-$NEW"
apply || true
rm "$FAKE/broken-$NEW"
check "--apply can be run again after that" 'apply && on_rust'

# ---- the way back --------------------------------------------------------------------
refuses "--back while the Rust app runs" "the Rust app still runs" back
quit_apps
touch "$FAKE/broken-$OLD"
check "a Swift app that does not start is not done" '! back && ! said "Proven" && said "Run this again: $SWITCH --back --old-agent $OLD"'
rm "$FAKE/broken-$OLD"
check "--back can be run again after that, and proves it" 'back && on_swift'
snapshot > "$T/before"
check "--back once more changes nothing and proves it again" 'back && on_swift && snapshot > "$T/now" && cmp "$T/before" "$T/now"'
check "  Tower.app and its agent file are still intact" 'shasum -c "$T/swift.sums" > /dev/null'
quit_apps
check "and the switch works again from there" 'apply && on_rust'

check "the script never stopped, signalled or unloaded anything" '[ ! -e "$FAKE/forbidden" ]'
echo "switch test: all passed"
