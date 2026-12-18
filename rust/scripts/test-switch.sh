#!/bin/bash
# Runs switch-to-rust.sh, its dry run, its way back and its failures in a scratch
# home with a fake launchctl. It starts no app, reads no Keychain item and touches
# nothing of this user's.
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

T="$(mktemp -d "${TMPDIR:-/tmp}/tower-switch.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" FAKE="$T/fake" TOWER_SWITCH_LOCK_WAIT=1
unset CLAUDE_CONFIG_DIR
SUPPORT="$HOME/Library/Application Support/Tower"
export SEAT_LOCK="$SUPPORT/.seat-keychain.lock"
AGENTS="$HOME/Library/LaunchAgents"
LINK="$HOME/.local/bin/tower"
SWIFT="$HOME/Applications/Tower.app/Contents/MacOS/Tower"
RUST="$HOME/Applications/Tower-rs.app/Contents/MacOS/tower-rs"
SWIFT_LABEL="ai.yonatan-hq.claude-limits"
RUST_LABEL="ai.yonyon.tower.rs"
mkdir -p "$HOME/.local/bin" "$HOME/.claude" "$AGENTS" "$SUPPORT" "$FAKE/bin" "$FAKE/loaded" \
  "${SWIFT%/*}" "${RUST%/*}"

# Remembers what is loaded, and notes whether the seat lock was held at each call.
# Starting the Rust app writes the quota mirror, unless the test broke it.
cat > "$FAKE/bin/launchctl" <<'EOF'
#!/bin/bash
lock=free
lockf -k -s -t 0 "$SEAT_LOCK" true || lock=held
echo "$* [$lock]" >> "$FAKE/calls"
case "$1" in
  print) [ -e "$FAKE/loaded/${2##*/}" ] ;;
  bootout) rm "$FAKE/loaded/${2##*/}" ;;
  bootstrap)
    label="$(basename "$3" .plist)"
    touch "$FAKE/loaded/$label"
    if [ "$label" = "ai.yonyon.tower.rs" ] && [ ! -e "$FAKE/broken" ]; then
      touch -t 203001010000 "$HOME/.claude/quota-cache.json"
    fi ;;
esac
EOF
chmod +x "$FAKE/bin/launchctl"
export PATH="$FAKE/bin:$PATH"

printf '#!/bin/bash\n' > "$SWIFT"
chmod +x "$SWIFT"
echo "older rust build" > "$RUST"
cp "$ROOT/rust/tests/fixtures/demo-store/"*.json "$SUPPORT/"
cp "$SUPPORT/accounts.json" "$HOME/.claude/quota-cache.json"
: > "$SEAT_LOCK"
echo "<plist/>" > "$AGENTS/$SWIFT_LABEL.plist"
echo "<string>$LINK</string>" > "$AGENTS/example.shared-mcp.plist"
ln -s "$SWIFT" "$LINK"
touch "$FAKE/loaded/$SWIFT_LABEL"

# Every file with its content, every link, and what launchd runs.
snapshot() {
  (
    cd "$HOME"
    find . -type f ! -path '*/switch-to-rust.undone-*' -exec shasum {} + | sort -k2
    find . -type l -exec stat -f '%N -> %Y' {} +
    ls "$FAKE/loaded"
  )
}
check() {
  if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1" >&2; exit 1; fi
}
called() { grep -qE -- "$1" "$FAKE/calls"; }
line_of() { grep -nE -- "$1" "$FAKE/calls" | head -1 | cut -d: -f1; }
unchanged() { snapshot > "$T/now"; diff "$T/before" "$T/now"; }
switch() { /bin/bash "$SWITCH" "$@"; }

args=(--app "$APP" --mcp-agent example.shared-mcp --wait 2)
snapshot > "$T/before"

# ---- dry run ---------------------------------------------------------------
switch "${args[@]}" > "$T/dry.txt"
check "a run without --apply changes nothing" unchanged
check "and only asks launchctl what is loaded" '! grep -v "^print " "$FAKE/calls"'
for words in "launchctl bootout" "launchctl disable" "ditto" "ln -sfn" "login-item on" "launchctl bootstrap" "launchctl kickstart"; do
  check "it prints: $words" 'grep -q "would run: .*$words" "$T/dry.txt"'
done

# ---- no seat lock, no switch -------------------------------------------------
lockf -k "$SEAT_LOCK" sleep 30 &
holder=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
  lockf -k -s -t 0 "$SEAT_LOCK" true || break
  sleep 0.2
done
: > "$FAKE/calls"
check "a seat lock another Tower holds refuses the switch" '! switch --apply "${args[@]}" > "$T/held.txt" 2>&1'
check "and says why" 'grep -q "no seat lock, no switch" "$T/held.txt"'
check "the dry run refuses too" '! switch "${args[@]}" > /dev/null 2>&1'
check "nothing changed" unchanged
check "and nothing was stopped" '! called "^(bootout|disable|bootstrap)"'
pkill -P "$holder" || true
kill "$holder" 2>/dev/null || true
wait "$holder" 2>/dev/null || true

rm "$SEAT_LOCK"
mkdir "$SEAT_LOCK"
check "a seat lock that cannot be opened refuses the switch" '! switch --apply "${args[@]}" > "$T/dir.txt" 2>&1'
check "and says why, again" 'grep -q "no seat lock, no switch" "$T/dir.txt"'
rmdir "$SEAT_LOCK"
: > "$SEAT_LOCK"
check "nothing changed there either" unchanged

# ---- the switch --------------------------------------------------------------
: > "$FAKE/calls"
shasum "$SWIFT" "$AGENTS/$SWIFT_LABEL.plist" > "$T/swift.sums"
switch --apply "${args[@]}" > "$T/apply.txt"
check "tower points at the Rust app" '[ "$(readlink "$LINK")" = "$RUST" ]'
check "the new build is installed" 'cmp -s "$APP/Contents/MacOS/tower-rs" "$RUST"'
check "only the Rust app runs" '[ "$(ls "$FAKE/loaded")" = "$RUST_LABEL" ]'
check "the Swift app and its LaunchAgent file are intact" 'shasum -c "$T/swift.sums" > /dev/null'
check "the Swift app stays off at login" 'called "^disable .*/$SWIFT_LABEL "'
check "the Swift app was stopped while the seat lock was held" 'called "^bootout .*/$SWIFT_LABEL \[held\]"'
check "the Rust app started after the lock was let go" 'called "^bootstrap .*/$RUST_LABEL.plist \[free\]"'
check "in that order" '[ "$(line_of "^bootout .*$SWIFT_LABEL")" -lt "$(line_of "^bootstrap .*$RUST_LABEL")" ]'
check "the shared MCP server restarted" 'called "^kickstart -k .*/example.shared-mcp "'
check "start at login names the installed app" 'grep -qF "$RUST" "$AGENTS/$RUST_LABEL.plist"'
check "it leaves switch-final to the user" 'grep -q "tower switch-final" "$T/apply.txt"'
check "a second switch is refused" '! switch --apply "${args[@]}" > /dev/null 2>&1'

# ---- the way back --------------------------------------------------------------
snapshot > "$T/switched"
: > "$FAKE/calls"
switch --back > "$T/back-dry.txt"
snapshot > "$T/now"
check "--back without --apply changes nothing" 'diff "$T/switched" "$T/now"'
switch --back --apply > "$T/back.txt"
check "--back --apply restores every file, link and app" unchanged
check "the Rust app was stopped while the seat lock was held" 'called "^bootout .*/$RUST_LABEL \[held\]"'
check "the Swift app is enabled again and started" 'called "^enable .*/$SWIFT_LABEL " && called "^bootstrap .*/$SWIFT_LABEL.plist \[free\]"'
check "a second way back is refused" '! switch --back --apply > /dev/null 2>&1'

# ---- a switch that fails half way -----------------------------------------------
touch "$FAKE/broken"
check "a Rust app that writes no quota mirror fails the switch" '! switch --apply "${args[@]}" > "$T/broken.txt" 2>&1'
check "for that reason" 'grep -q "no new .*quota-cache.json" "$T/broken.txt"'
check "and the failed switch undid itself" unchanged

echo "switch test: all passed"
