#!/usr/bin/env bash
# shellcheck disable=SC2016
# SC2016 is intentional everywhere in this file: mock bodies are written as
# single-quoted strings so their variables expand at mock runtime, not while
# write_mock generates the mock scripts.

# Focused offline tests for update.sh. Every app and GitHub side effect is
# redirected to temporary fixtures or a command mock, and the app destination
# is sandboxed by the same TOWER_TEST_INSTALLED hook install.sh honors.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/tower-update-test.XXXXXX")"
TEST_ROOT="$(cd -P "$TEST_ROOT" && /bin/pwd -P)"
PROJECT_ROOT="$TEST_ROOT/project"
MOCK_BIN="$TEST_ROOT/bin"
FIXTURES="$TEST_ROOT/fixtures"
INSTALLED="$TEST_ROOT/installed"
LOG="$TEST_ROOT/calls.log"
TOWER_TEST_NO_RUN=0
# The artifact the gh mock offers, and the short sha the unpacked bundle stamps.
ARTIFACT_SHA="f00dcafe"
NEW_SHA="f00dcaf"

cleanup() {
  rm -rf "$TEST_ROOT"
}
trap cleanup EXIT

mkdir -p "$PROJECT_ROOT/scripts" "$MOCK_BIN" "$FIXTURES"
cp "$ROOT/scripts/install.sh" "$ROOT/scripts/update.sh" "$ROOT/scripts/sign-app.sh" "$ROOT/scripts/install-common.sh" "$PROJECT_ROOT/scripts/"
chmod +x "$PROJECT_ROOT/scripts/"*.sh

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_file() {
  [ -f "$1" ] || fail "expected file: $1"
}

assert_contains() {
  grep -F "$1" "$2" >/dev/null || fail "expected $2 to contain: $1"
}

assert_not_contains() {
  if [ -f "$2" ]; then
    ! grep -F "$1" "$2" >/dev/null || fail "expected $2 not to contain: $1"
  fi
}

assert_stdout_contains() {
  printf '%s' "$1" | grep -F "$2" >/dev/null || fail "expected output to contain: $2 (got: $1)"
}

write_mock() {
  local name="$1"
  shift
  printf '%s\n' '#!/usr/bin/env bash' "$@" > "$MOCK_BIN/$name"
  chmod +x "$MOCK_BIN/$name"
}

# rm, mkdir and cp pass through to the real binaries: every argument update.sh
# or the delegated install.sh can hand them resolves inside TEST_ROOT (the
# destination comes from TOWER_TEST_INSTALLED, the download dir under TMPDIR),
# so the suite exercises real filesystem behavior including replacing a
# pre-existing install.
write_mock pkill 'echo "pkill $*" >> "$TOWER_TEST_LOG"' 'exit 1'
write_mock mv 'echo "mv $*" >> "$TOWER_TEST_LOG"' '/bin/mv "$@"'
write_mock open 'echo "open $*" >> "$TOWER_TEST_LOG"'
write_mock sleep 'echo "sleep $*" >> "$TOWER_TEST_LOG"'
# Each row separates the owner, executable and arguments with tabs.
write_mock ps \
  'echo "ps $*" >> "$TOWER_TEST_LOG"' \
  '[ "$*" = "-xww -U $(id -u) -o comm=" ] || exit 2' \
  'if [ -f "$TOWER_TEST_LOG.ps-fail" ]; then echo "private detail" >&2; exit 2; fi' \
  'if [ -f "$TOWER_TEST_LOG.late" ] && ! grep -q "^codesign --verify .*\.tower-install\." "$TOWER_TEST_LOG"; then exit 0; fi' \
  '[ -s "$TOWER_TEST_LOG.legacy" ] || exit 0' \
  'while IFS="$(printf "\t")" read -r owner program args; do' \
  '  if [ "$owner" = "$3" ]; then echo "$program"; fi' \
  'done < "$TOWER_TEST_LOG.legacy"'
write_mock pgrep \
  'echo "pgrep $*" >> "$TOWER_TEST_LOG"' \
  'echo "$TOWER_TEST_PROCESS" | grep -Eq -- "${!#}" || exit 1' \
  'if [ "${TOWER_TEST_NOT_RUNNING:-0}" = 1 ]; then exit 1; fi' \
  'if grep -q "^pkill " "$TOWER_TEST_LOG" && ! grep -q "^open " "$TOWER_TEST_LOG"; then exit 1; fi' \
  'exit 0'
write_mock find 'echo "find $*" >> "$TOWER_TEST_LOG"'
write_mock mkdir \
  'echo "mkdir $*" >> "$TOWER_TEST_LOG"' \
  'if [ "${TOWER_TEST_LATE_LINK:-}" = "${!#}" ]; then' \
  '  /bin/ln -s "$TOWER_TEST_LATE_LINK.real" "$TOWER_TEST_LATE_LINK"; exit $?' \
  'fi' \
  '/bin/mkdir "$@" || exit 1' \
  'if [ -f "$TOWER_TEST_LOG.deny" ] && [ "${!#}" = "$TOWER_TEST_INSTALLED" ]; then chmod 300 "${!#}"; fi'
write_mock rm \
  'echo "rm $*" >> "$TOWER_TEST_LOG"' \
  '/bin/rm "$@"'
write_mock cp \
  'echo "cp $*" >> "$TOWER_TEST_LOG"' \
  '/bin/cp "$@"'
# Unpacks the fixture archive the way real ditto would: a runnable bundle whose
# Info.plist carries the build stamp the release build would have produced.
write_mock ditto \
  'echo "ditto $*" >> "$TOWER_TEST_LOG"' \
  'destination="${!#}"' \
  '/bin/mkdir -p "$destination/Tower.app/Contents/MacOS"' \
  'printf fixture > "$destination/Tower.app/Contents/MacOS/Tower"' \
  'chmod +x "$destination/Tower.app/Contents/MacOS/Tower"' \
  'printf "%s\n" "<?xml version=\"1.0\" encoding=\"UTF-8\"?>" "<plist version=\"1.0\"><dict>" "<key>CFBundleIdentifier</key><string>ai.yonyon.tower</string>" "<key>CFBundleExecutable</key><string>Tower</string>" "<key>CFBundleVersion</key><string>$TOWER_TEST_NEW_SHA</string>" "</dict></plist>" > "$destination/Tower.app/Contents/Info.plist"'
write_mock gh \
  'echo "gh $*" >> "$TOWER_TEST_LOG"' \
  'if [ "$1" = "api" ] && [ "${TOWER_TEST_NO_RUN:-0}" = 1 ] && printf "%s" "$2" | grep -F "/runs?" >/dev/null; then exit 0; fi' \
  'if [ "$1" = "api" ] && printf "%s" "$2" | grep -F "/runs?" >/dev/null; then echo "123"; exit 0; fi' \
  'if [ "$1" = "api" ] && [ "${TOWER_TEST_NO_ARTIFACT:-0}" = 1 ] && printf "%s" "$2" | grep -F "/artifacts?" >/dev/null; then exit 0; fi' \
  'if [ "$1" = "api" ] && printf "%s" "$2" | grep -F "/artifacts?" >/dev/null; then echo "tower-app-'"$ARTIFACT_SHA"'"; exit 0; fi' \
  'if [ "$1" = "run" ] && [ "$2" = "download" ]; then' \
  '  destination="${!#}"' \
  '  /bin/cp "$TOWER_TEST_FIXTURES/Tower.app.zip" "$destination/Tower.app.zip"' \
  '  /bin/cp "$TOWER_TEST_FIXTURES/Tower.app.zip.sha256" "$destination/Tower.app.zip.sha256"' \
  '  exit 0' \
  'fi' \
  'echo "unexpected gh invocation: $*" >&2' \
  'exit 64'

# install.sh re-signs a downloaded bundle (#121). The update tests run on a
# machine with no "Tower Dev" identity, so the bundle keeps its own signature.
write_mock security 'echo "security $*" >> "$TOWER_TEST_LOG"' 'echo "     0 valid identities found"'
write_mock codesign \
  'echo "codesign $*" >> "$TOWER_TEST_LOG"' \
  'if [ "$1" = --verify ]; then' \
  '  [ "$*" = "--verify --deep --strict ${!#}" ] && [ ! -e "${!#}/invalid" ] || exit 1' \
  'elif [ -f "$3/unreadable" ]; then echo "Signature=adhoc" >&2; exit 1' \
  'elif [ -f "$3/signature" ]; then cat "$3/signature" >&2' \
  'else echo "Signature=adhoc" >&2; fi'

printf 'fixture archive\n' > "$FIXTURES/Tower.app.zip"
(cd "$FIXTURES" && shasum -a 256 Tower.app.zip > Tower.app.zip.sha256)

run_update() {
  run_script update.sh "$INSTALLED" "$@"
}

# Keep the process table independent of the spelling passed to either script.
run_script() {
  local script="$1" destination="$2"
  shift 2
  # Exercise the download path even when calling the installer directly.
  if [ "$script" = install.sh ]; then set -- --from-artifact; fi
  : > "$LOG"
  PATH="$MOCK_BIN:$PATH" \
  TMPDIR="$TEST_ROOT" \
  TOWER_TEST_LOG="$LOG" \
  TOWER_TEST_FIXTURES="$FIXTURES" \
  TOWER_TEST_PROCESS="$TEST_ROOT/installed/Tower.app/Contents/MacOS/Tower" \
  TOWER_TEST_INSTALLED="$destination" \
  TOWER_TEST_NO_RUN="$TOWER_TEST_NO_RUN" \
  TOWER_TEST_NO_ARTIFACT="${TOWER_TEST_NO_ARTIFACT:-0}" \
  TOWER_TEST_NOT_RUNNING="${TOWER_TEST_NOT_RUNNING:-0}" \
  TOWER_TEST_NEW_SHA="$NEW_SHA" \
  "$PROJECT_ROOT/scripts/$script" "$@"
}

install_fake_app() {
  local sha="$1"
  mkdir -p "$INSTALLED/Tower.app/Contents/MacOS"
  printf binary > "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  chmod +x "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  printf '%s\n' \
    '<?xml version="1.0" encoding="UTF-8"?>' \
    '<plist version="1.0"><dict>' \
    '<key>CFBundleExecutable</key><string>Tower</string>' \
    "  <key>CFBundleIdentifier</key><string>ai.yonyon.tower</string><key>CFBundleVersion</key><string>$sha</string>" \
    '</dict></plist>' \
    > "$INSTALLED/Tower.app/Contents/Info.plist"
}

test_installs_newer_artifact_and_reports_shas() {
  install_fake_app aaaaaaa
  out="$(run_update)"
  assert_contains 'gh api repos/yonatangross/tower/actions/workflows/release-app.yml/runs?' "$LOG"
  assert_contains ' -q .workflow_runs' "$LOG"
  assert_contains 'gh run download 123' "$LOG"
  assert_contains 'ditto -x -k' "$LOG"
  assert_contains 'pkill ' "$LOG"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  assert_contains "<string>$NEW_SHA</string>" "$INSTALLED/Tower.app/Contents/Info.plist"
  assert_stdout_contains "$out" "Build sha: aaaaaaa -> $NEW_SHA"
  rm -rf "$INSTALLED"
}

test_skips_when_already_current() {
  install_fake_app "$NEW_SHA"
  out="$(run_update)"
  assert_contains "pgrep -U $(id -u) -f ^" "$LOG"
  assert_contains 'gh api ' "$LOG"
  assert_not_contains 'ditto ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_not_contains 'open ' "$LOG"
  assert_stdout_contains "$out" "Already at $NEW_SHA"
  assert_contains "<string>$NEW_SHA</string>" "$INSTALLED/Tower.app/Contents/Info.plist"
  rm -rf "$INSTALLED"
}

test_current_but_not_running_relaunches() {
  install_fake_app "$NEW_SHA"
  echo "$1" > "$INSTALLED/Tower.app/signature"
  TOWER_TEST_NOT_RUNNING=1
  out="$(run_update)"
  TOWER_TEST_NOT_RUNNING=0
  assert_contains "open $INSTALLED/Tower.app" "$LOG"
  assert_contains "codesign --verify --deep --strict $INSTALLED/Tower.app" "$LOG"
  assert_contains "codesign -dv --verbose=4 $INSTALLED/Tower.app" "$LOG"
  assert_not_contains 'ditto ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_stdout_contains "$out" 'relaunching'
  rm -rf "$INSTALLED"
}

test_invalid_current_app() {
  local fault="$1" app="$INSTALLED/Tower.app" out expected file
  install_fake_app "$NEW_SHA"
  touch "$app/original"
  case "$fault" in
    id) plutil -replace CFBundleIdentifier -string ai.yonyon.tower.other "$app/Contents/Info.plist"; expected=identifier ;;
    declared) plutil -replace CFBundleExecutable -string Other "$app/Contents/Info.plist"; expected=executable ;;
    missing) rm "$app/Contents/MacOS/Tower"; expected=executable ;;
    nonexec) chmod -x "$app/Contents/MacOS/Tower"; expected=executable ;;
    signature) touch "$app/invalid"; expected=signature ;;
    other) echo 'Authority=Other' > "$app/signature"; expected=signer ;;
    unavailable) echo 'Authority=(unavailable)' > "$app/signature"; expected=signer ;;
    unreadable) touch "$app/unreadable"; expected=signer ;;
    link|contents|plist|macos|binary)
      case "$fault" in
        link) file="$app" ;;
        contents) file="$app/Contents" ;;
        plist) file="$app/Contents/Info.plist" ;;
        macos) file="$app/Contents/MacOS" ;;
        binary) file="$app/Contents/MacOS/Tower" ;;
      esac
      mv "$file" "$file.real"
      ln -s "$file.real" "$file"
      expected=link ;;
  esac
  if out="$(TOWER_TEST_NOT_RUNNING=1 run_update 2>&1)"; then fail "accepted current app with $fault"; fi
  assert_stdout_contains "$out" "$expected"
  assert_stdout_contains "$out" "$app"
  assert_stdout_contains "$out" "Quit Tower. Move $app to another folder."
  assert_stdout_contains "$out" 'scripts/install.sh --from-artifact'
  assert_not_contains 'open ' "$LOG"
  assert_not_contains 'download ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_not_contains 'mv ' "$LOG"
  assert_file "$app/original"
  rm -rf "$INSTALLED"
}

test_prestamp_build_does_not_skip() {
  install_fake_app 1
  out="$(run_update)"
  assert_contains 'ditto -x -k' "$LOG"
  assert_stdout_contains "$out" "Build sha: 1 -> $NEW_SHA"
  rm -rf "$INSTALLED"
}

test_installs_when_nothing_installed() {
  out="$(run_update)"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  assert_stdout_contains "$out" "Build sha: not-installed -> $NEW_SHA"
  rm -rf "$INSTALLED"
}

test_rejects_arguments() {
  if out="$(run_update extra 2>&1)"; then
    fail 'expected stray argv to be rejected'
  fi
  assert_stdout_contains "$out" 'Usage: scripts/update.sh'
  assert_not_contains 'gh ' "$LOG"
}

test_fails_when_no_unexpired_artifact() {
  install_fake_app aaaaaaa
  TOWER_TEST_NO_ARTIFACT=1
  if out="$(run_update 2>&1)"; then
    fail 'expected missing artifact to fail'
  fi
  TOWER_TEST_NO_ARTIFACT=0
  assert_stdout_contains "$out" 'No unexpired Tower artifact was found'
  assert_not_contains 'ditto ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  rm -rf "$INSTALLED"
}

test_fails_when_no_successful_run() {
  install_fake_app aaaaaaa
  TOWER_TEST_NO_RUN=1
  if out="$(run_update 2>&1)"; then
    fail 'expected missing workflow run to fail'
  fi
  TOWER_TEST_NO_RUN=0
  assert_stdout_contains "$out" 'No successful main release-app workflow run was found.'
  assert_not_contains 'ditto ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_contains '<string>aaaaaaa</string>' "$INSTALLED/Tower.app/Contents/Info.plist"
  rm -rf "$INSTALLED"
}

test_interrupted_swap_blocks_current_relaunch() {
  local backup="$INSTALLED/.tower-install.powerloss/previous.app" out
  install_fake_app "$NEW_SHA"
  mkdir -p "$backup"
  touch "$backup/original"
  if out="$(TOWER_TEST_NOT_RUNNING=1 run_update 2>&1)"; then fail 'ignored interrupted swap'; fi
  assert_stdout_contains "$out" "$backup"
  assert_stdout_contains "$out" "Move $backup to another folder"
  assert_not_contains 'gh ' "$LOG"
  assert_not_contains 'open ' "$LOG"
  assert_file "$backup/original"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  rm -rf "$INSTALLED"
}

# These fixtures run both entry points against the same physical app.
assert_no_install_actions() {
  if grep -Eq '^(gh|pkill|mkdir|cp|ditto|mv|open) ' "$LOG"; then
    cat "$LOG" >&2
    fail "changed the installation or contacted GitHub"
  fi
  assert_file "$INSTALLED/Tower.app/original"
}

test_rejected_folder() {
  local script="$1" destination="$2" expected="$3" out
  if out="$(cd "$TEST_ROOT" && run_script "$script" "$destination" 2>&1)"; then
    fail "$script accepted $destination"
  fi
  assert_stdout_contains "$out" "${destination:-$HOME/Applications}"
  assert_stdout_contains "$out" "$expected"
  if [ -L "$destination" ]; then
    assert_stdout_contains "$out" "is a link to $expected"
    assert_stdout_contains "$out" 'Move the link aside, run mkdir'
  else
    assert_stdout_contains "$out" 'physical'
  fi
  assert_no_install_actions
}

test_destination_spellings() {
  local script
  install_fake_app "$NEW_SHA"
  touch "$INSTALLED/Tower.app/original"
  ln -s "$INSTALLED" "$TEST_ROOT/alias"
  ln -s "$TEST_ROOT" "$TEST_ROOT/parent"
  for script in install.sh update.sh; do
    test_rejected_folder "$script" "$TEST_ROOT/alias" "$INSTALLED"
    test_rejected_folder "$script" "$TEST_ROOT/parent/installed" "$INSTALLED"
    test_rejected_folder "$script" installed "$INSTALLED"
    test_rejected_folder "$script" "$INSTALLED/" "$INSTALLED"
    test_rejected_folder "$script" "$TEST_ROOT//installed" "$INSTALLED"
    test_rejected_folder "$script" "$TEST_ROOT/parent/new/Applications" "$TEST_ROOT/new/Applications"
    # With no override the script appends /Applications to HOME itself.
    HOME="$TEST_ROOT/" test_rejected_folder "$script" "" "$TEST_ROOT/Applications"
  done
  [ ! -e "$TEST_ROOT/new" ] && [ ! -e "$TEST_ROOT/Applications" ] || fail "created an ambiguous destination"
  rm -rf "$INSTALLED"
}

test_link_appearing_at_mkdir() {
  local destination="$TEST_ROOT/late" out
  mkdir "$destination.real"
  if out="$(TOWER_TEST_LATE_LINK="$destination" run_script install.sh "$destination" 2>&1)"; then
    fail "accepted a new link"
  fi
  assert_stdout_contains "$out" "$destination.real"
  assert_not_contains 'cp -R ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_not_contains 'mv ' "$LOG"
  assert_not_contains 'open ' "$LOG"
}

test_legacy_process_elsewhere() {
  local uid outside script out
  uid="$(id -u)"
  outside="/Applications/HQ  Claude [Old] Limits.app/Contents/MacOS/HQClaudeLimits"
  install_fake_app "$NEW_SHA"
  touch "$INSTALLED/Tower.app/original"
  printf '%s\t%s\t%s\n' "$uid" "$INSTALLED/Limits.app/Contents/MacOS/HQClaudeLimits" status \
    "$uid" "$outside" 'login-item status' > "$LOG.legacy"
  for script in install.sh update.sh; do
    if out="$(run_script "$script" "$INSTALLED" 2>&1)"; then fail "ignored external legacy app"; fi
    assert_stdout_contains "$out" "$outside"
    assert_stdout_contains "$out" 'Quit it first, then try again'
    if [[ "$out" == *"login-item status"* ]]; then fail "printed process arguments"; fi
    assert_no_install_actions
  done
  printf '%s\t%s\t%s\n' "$((uid + 1))" "$outside" status > "$LOG.legacy"
  run_script install.sh "$INSTALLED"
  assert_contains "ps -xww -U $uid -o comm=" "$LOG"
  assert_contains "open $INSTALLED/Tower.app" "$LOG"
  rm -f "$LOG.legacy"
  rm -rf "$INSTALLED"
}

test_denied_listing() {
  local script="$1" folder="$2" out rc=0
  install_fake_app "$NEW_SHA"
  touch "$INSTALLED/Tower.app/original"
  mkdir -p "$INSTALLED/.tower-install.hidden/previous.app"
  chmod 300 "$folder"
  (cd "$folder" && /bin/pwd -P >/dev/null) || fail "fixture cannot enter $folder"
  if /bin/ls -A "$folder" >/dev/null 2>&1; then fail "fixture can list $folder"; fi
  out="$(run_script "$script" "$INSTALLED" 2>&1)" || rc=$?
  chmod 700 "$folder"
  [ "$rc" != 0 ] || fail "$script accepted an unlistable folder"
  assert_stdout_contains "$out" "Cannot list $folder"
  assert_no_install_actions
  assert_not_contains 'ps ' "$LOG"
  rm -rf "$INSTALLED"
}

test_denied_after_mkdir() {
  local out rc=0
  touch "$LOG.deny"
  out="$(run_script install.sh "$INSTALLED" 2>&1)" || rc=$?
  chmod 700 "$INSTALLED"
  rm "$LOG.deny"
  [ "$rc" != 0 ] || fail "missed listing failure after mkdir"
  assert_stdout_contains "$out" "Cannot list $INSTALLED"
  assert_not_contains 'cp -R ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_not_contains 'mv ' "$LOG"
  assert_not_contains 'open ' "$LOG"
  rm -rf "$INSTALLED"
}

test_stored_case() {
  local script="$1"
  install_fake_app "$NEW_SHA"
  touch "$INSTALLED/Tower.app/original"
  if [ "$TEST_ROOT/Installed" -ef "$INSTALLED" ]; then
    test_rejected_folder "$script" "$TEST_ROOT/Installed" "$INSTALLED"
    echo "PASS: $script rejected incorrect folder case"
  else
    echo "SKIP: $script folder case check on a case-sensitive volume"
  fi
  rm -rf "$INSTALLED"
}

test_argument_only() {
  local script="$1" out
  install_fake_app "$NEW_SHA"
  printf '%s\t%s\t%s\n' "$(id -u)" /usr/bin/file '-b /Applications/Old.app/Contents/MacOS/HQClaudeLimits' > "$LOG.legacy"
  out="$(run_script "$script" "$INSTALLED" 2>&1)" || fail "mistook an argument for a process: $out"
  if [[ "$out" == *"/usr/bin/file"* || "$out" == *HQClaudeLimits* ]]; then fail "printed arguments"; fi
  assert_contains "ps -xww -U $(id -u) -o comm=" "$LOG"
  rm -f "$LOG.legacy"
  rm -rf "$INSTALLED"
}

test_process_listing_failed() {
  local script="$1" out
  install_fake_app "$NEW_SHA"
  touch "$INSTALLED/Tower.app/original" "$LOG.ps-fail"
  if out="$(run_script "$script" "$INSTALLED" 2>&1)"; then fail "ignored ps failure"; fi
  assert_stdout_contains "$out" 'Could not check for running legacy apps'
  if [[ "$out" == *"private detail"* ]]; then fail "printed ps diagnostics"; fi
  assert_no_install_actions
  rm -f "$LOG.ps-fail"
  rm -rf "$INSTALLED"
}

test_legacy_start_during_install() {
  local out outside="/Applications/Old Tower.app/Contents/MacOS/HQClaudeLimits"
  install_fake_app aaaaaaa
  touch "$INSTALLED/Tower.app/original" "$LOG.late"
  printf '%s\t%s\t%s\n' "$(id -u)" "$outside" status > "$LOG.legacy"
  if out="$(run_script install.sh "$INSTALLED" 2>&1)"; then fail "missed late legacy start"; fi
  assert_stdout_contains "$out" "$outside"
  assert_contains 'codesign --verify' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_not_contains 'mv ' "$LOG"
  assert_not_contains 'open ' "$LOG"
  assert_file "$INSTALLED/Tower.app/original"
  rm -f "$LOG.late" "$LOG.legacy"
  rm -rf "$INSTALLED"
}

for entry in install.sh update.sh; do
  test_denied_listing "$entry" "$INSTALLED"
  test_denied_listing "$entry" "$INSTALLED/.tower-install.hidden"
  test_stored_case "$entry"
  test_argument_only "$entry"
  test_process_listing_failed "$entry"
done
test_denied_after_mkdir
test_legacy_start_during_install
echo 'PASS: directory listing, executable-only checks and late legacy start'
test_destination_spellings
test_link_appearing_at_mkdir
test_legacy_process_elsewhere
echo 'PASS: install and update destination checks and external legacy app handling'
test_interrupted_swap_blocks_current_relaunch
test_installs_newer_artifact_and_reports_shas
test_skips_when_already_current
test_current_but_not_running_relaunches 'Signature=adhoc'
test_current_but_not_running_relaunches 'Authority=Tower Dev'
for fault in id declared missing nonexec signature link contents plist macos binary other unavailable unreadable; do
  test_invalid_current_app "$fault"
done
echo 'PASS: verified current app before relaunch and refused thirteen invalid copies'
test_prestamp_build_does_not_skip
test_installs_when_nothing_installed
test_rejects_arguments
test_fails_when_no_unexpired_artifact
test_fails_when_no_successful_run
echo 'PASS: update.sh lookup, skip, relaunch, delegate, and sha reporting'
