#!/usr/bin/env bash
# shellcheck disable=SC2016
# SC2016 is intentional everywhere in this file: mock bodies are written as
# single-quoted strings so their variables expand at mock runtime, not while
# write_mock generates the mock scripts.

# Focused offline tests for install.sh. Every app and GitHub side effect is
# redirected to temporary fixtures or a command mock.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/tower-install-test.XXXXXX")"
# macOS can spell the temporary directory as /var or /private/var.
TEST_ROOT="$(cd -P "$TEST_ROOT" && /bin/pwd -P)"
PROJECT_ROOT="$TEST_ROOT/project"
MOCK_BIN="$TEST_ROOT/bin"
FIXTURES="$TEST_ROOT/fixtures"
PROCESS_ROOT="$TEST_ROOT/installed"
INSTALLED="$PROCESS_ROOT"
LOG="$TEST_ROOT/calls.log"
TOWER_TEST_NO_RUN=0

cleanup() {
  rm -rf "$TEST_ROOT"
}
trap cleanup EXIT

mkdir -p "$PROJECT_ROOT/scripts" "$MOCK_BIN" "$FIXTURES"
cp "$ROOT/scripts/install.sh" "$PROJECT_ROOT/scripts/install.sh"
cp "$ROOT/scripts/install-common.sh" "$PROJECT_ROOT/scripts/"
cp "$ROOT/scripts/sign-app.sh" "$PROJECT_ROOT/scripts/sign-app.sh"
chmod +x "$PROJECT_ROOT/scripts/install.sh"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_file() {
  [ -f "$1" ] || fail "expected file: $1"
}

assert_not_file() {
  [ ! -e "$1" ] || fail "unexpected path: $1"
}

assert_contains() {
  grep -F "$1" "$2" >/dev/null || fail "expected $2 to contain: $1"
}

assert_not_contains() {
  if [ -f "$2" ]; then
    ! grep -F "$1" "$2" >/dev/null || fail "expected $2 not to contain: $1"
  fi
}

write_mock() {
  local name="$1"
  shift
  printf '%s\n' '#!/usr/bin/env bash' "$@" > "$MOCK_BIN/$name"
  chmod +x "$MOCK_BIN/$name"
}

# mkdir and cp pass through to the real binaries: every argument install.sh can
# hand them resolves inside TEST_ROOT (DEST_DIR comes from TOWER_TEST_INSTALLED,
# DOWNLOAD_DIR lives under TMPDIR), so the suite exercises real filesystem
# behavior and the sandboxing rests on the destination hook, not on pretending.
write_mock pkill \
  'echo "pkill $*" >> "$TOWER_TEST_LOG"' \
  'if [ "$TOWER_TEST_FAILURE" = changed_stop ]; then touch "$TOWER_TEST_INSTALLED/Tower.app/invalid"; fi' \
  '[ -f "$TOWER_TEST_LOG.running" ] || exit 1' \
  'if [ "$TOWER_TEST_FAILURE" != stuck_new ]; then /bin/rm "$TOWER_TEST_LOG.running"; fi'
write_mock open \
  'echo "open $*" >> "$TOWER_TEST_LOG"' \
  'if [ "$TOWER_TEST_FAILURE" = changed_login ]; then touch "$1/invalid"; fi' \
  '[ "$TOWER_TEST_FAILURE" != launch ] || exit 1' \
  'touch "$TOWER_TEST_LOG.running"'
write_mock sleep \
  'echo "sleep $*" >> "$TOWER_TEST_LOG"' \
  'case "$TOWER_TEST_FAILURE:$1" in' \
  '  stuck_new:3) kill -HUP "$PPID" ;;' \
  '  HUP:3|INT:3|TERM:3) kill -s "$TOWER_TEST_FAILURE" "$PPID" ;;' \
  'esac'
write_mock ps \
  '[ "$*" = "-xww -U $(id -u) -o comm=" ] || exit 2' \
  'if [ "$TOWER_TEST_FAILURE" = stuck_sibling ]; then' \
  '  echo "$TOWER_TEST_PROCESS_ROOT/Limits.app/Contents/MacOS/HQClaudeLimits"' \
  'fi'
write_mock pgrep \
  'echo "pgrep $*" >> "$TOWER_TEST_LOG"' \
  'matches() { echo "$TOWER_TEST_PROCESS_ROOT/$1" | grep -Eq -- "$2"; }' \
  'if [ "$TOWER_TEST_FAILURE" = stuck_sibling ]; then' \
  '  matches "Limits.app/Contents/MacOS/HQClaudeLimits" "${!#}" && exit 0' \
  'fi' \
  'matches "Tower.app/Contents/MacOS/Tower" "${!#}" || exit 1' \
  'if [ -f "$TOWER_TEST_LOG.running" ]; then' \
  '  [ "$TOWER_TEST_FAILURE" != exited ] || exit 1' \
  '  exit 0' \
  'fi' \
  'case "$TOWER_TEST_FAILURE" in' \
  '  stuck_old) exit 0 ;;' \
  '  slow)' \
  '    if [ ! -f "$TOWER_TEST_LOG.waited" ]; then touch "$TOWER_TEST_LOG.waited"; exit 0; fi' \
  '    echo "old process exited" >> "$TOWER_TEST_LOG" ;;' \
  'esac' \
  'exit 1'
write_mock mkdir \
  'echo "mkdir $*" >> "$TOWER_TEST_LOG"' \
  '/bin/mkdir "$@"'
write_mock rm 'echo "rm $*" >> "$TOWER_TEST_LOG"' 'if [ "${TOWER_TEST_REAL_RM:-0}" = 1 ]; then /bin/rm "$@"; fi'
# find and mv pass through like mkdir and cp: DEST_DIR is inside TEST_ROOT, and
# the sibling-bundle tests (#14) need the real search and the real move.
write_mock find \
  'echo "find $*" >> "$TOWER_TEST_LOG"' \
  '/usr/bin/find "$@"'
write_mock mv \
  'echo "mv $*" >> "$TOWER_TEST_LOG"' \
  'if [ -f "$TOWER_TEST_LOG.running" ] && [ "$1" -ef "$TOWER_TEST_PROCESS_ROOT/Tower.app" ]; then' \
  '  echo "moved running app" >> "$TOWER_TEST_LOG"' \
  'fi' \
  'case "${TOWER_TEST_FAILURE:-}:$1" in' \
  '  changed_recovery:*/.tower-install.*/Tower.app) exit 1 ;;' \
  '  changed_recovery:*/Tower.app|changed_backup:*/Tower.app)' \
  '    if [[ "$2" = */previous.app ]]; then /bin/mv "$@" && touch "$2/invalid"; exit $?; fi ;;' \
  '  swap:*/.tower-install.*/Tower.app|restore:*/.tower-install.*/Tower.app|restore:*/previous.app) exit 1 ;;' \
  '  changed_restore:*/.tower-install.*/Tower.app) exit 1 ;;' \
  '  changed_restore:*/previous.app|changed_launch:*/.tower-install.*/Tower.app)' \
  '    /bin/mv "$@" && touch "$2/invalid"; exit $? ;;' \
  'esac' \
  '/bin/mv "$@"'
write_mock cp \
  'echo "cp $*" >> "$TOWER_TEST_LOG"' \
  'if [ "${TOWER_TEST_FAILURE:-}" = copy ]; then /bin/mkdir -p "${!#}"; exit 1; fi' \
  '/bin/cp "$@"'
write_mock ditto \
  'echo "ditto $*" >> "$TOWER_TEST_LOG"' \
  'destination="${!#}"' \
  '/bin/mkdir -p "$destination/Tower.app/Contents/MacOS"' \
  'printf fixture > "$destination/Tower.app/Contents/MacOS/Tower"' \
  'chmod +x "$destination/Tower.app/Contents/MacOS/Tower"' \
  'plutil -create xml1 "$destination/Tower.app/Contents/Info.plist"' \
  'plutil -insert CFBundleIdentifier -string ai.yonyon.tower "$destination/Tower.app/Contents/Info.plist"' \
  'plutil -insert CFBundleExecutable -string Tower "$destination/Tower.app/Contents/Info.plist"'
write_mock gh \
  'echo "gh $*" >> "$TOWER_TEST_LOG"' \
  'if [ "$1" = "api" ] && [ "${TOWER_TEST_NO_RUN:-0}" = 1 ] && printf "%s" "$2" | grep -F "/runs?" >/dev/null; then exit 0; fi' \
  'if [ "$1" = "api" ] && printf "%s" "$2" | grep -F "/runs?" >/dev/null; then echo "123"; exit 0; fi' \
  'if [ "$1" = "api" ] && printf "%s" "$2" | grep -F "/artifacts?" >/dev/null; then echo "tower-app-deadbeef"; exit 0; fi' \
  'if [ "$1" = "run" ] && [ "$2" = "download" ]; then' \
  '  destination="${!#}"' \
  '  /bin/cp "$TOWER_TEST_FIXTURES/Tower.app.zip" "$destination/Tower.app.zip"' \
  '  /bin/cp "$TOWER_TEST_FIXTURES/Tower.app.zip.sha256" "$destination/Tower.app.zip.sha256"' \
  '  exit 0' \
  'fi' \
  'if [ "$1" = "release" ] && [ "$2" = "download" ]; then' \
  '  destination="${!#}"' \
  '  /bin/cp "$TOWER_TEST_FIXTURES/Tower.app.zip" "$destination/Tower.app.zip"' \
  '  /bin/cp "$TOWER_TEST_FIXTURES/Tower.app.zip.sha256" "$destination/Tower.app.zip.sha256"' \
  '  exit 0' \
  'fi' \
  'echo "unexpected gh invocation: $*" >&2' \
  'exit 64'

# #121 signing. TOWER_TEST_IDENTITY=1 makes this machine hold a "Tower Dev"
# identity; codesign only records what install.sh asked of it.
write_mock security \
  'echo "security $*" >> "$TOWER_TEST_LOG"' \
  'if [ "${TOWER_TEST_IDENTITY:-0}" = 1 ]; then' \
  '  echo "  1) 0123456789012345678901234567890123456789 \"Tower Dev\""' \
  '  echo "     1 valid identities found"' \
  'else' \
  '  echo "     0 valid identities found"' \
  'fi'
write_mock codesign \
  'echo "codesign $*" >> "$TOWER_TEST_LOG"' \
  'if [ "$1" = -dv ]; then' \
  '  if [ -f "$3/unreadable" ]; then echo "Signature=adhoc" >&2; exit 1; fi' \
  '  if [ -f "$3/signature" ]; then cat "$3/signature" >&2; else echo "Signature=adhoc" >&2; fi' \
  'elif [ "$1" = --verify ] && [ -f "${!#}/invalid" ]; then exit 1; fi'

printf 'fixture archive\n' > "$FIXTURES/Tower.app.zip"
(cd "$FIXTURES" && shasum -a 256 Tower.app.zip > Tower.app.zip.sha256)

run_install() {
  : > "$LOG"
  rm -f "$LOG.running" "$LOG.waited"
  PATH="$MOCK_BIN:$PATH" \
  TMPDIR="$TEST_ROOT" \
  TOWER_TEST_FAILURE="${TOWER_TEST_FAILURE:-}" \
  TOWER_TEST_LOG="$LOG" \
  TOWER_TEST_FIXTURES="$FIXTURES" \
  TOWER_TEST_PROCESS_ROOT="$PROCESS_ROOT" \
  TOWER_TEST_INSTALLED="$INSTALLED" \
  TOWER_TEST_NO_RUN="$TOWER_TEST_NO_RUN" \
  TOWER_INSTALL_FROM="${TOWER_INSTALL_FROM:-}" \
  TOWER_TEST_IDENTITY="${TOWER_TEST_IDENTITY:-0}" \
  TOWER_SIBLING_TIMEOUT="${TOWER_SIBLING_TIMEOUT:-10}" \
  "$PROJECT_ROOT/scripts/install.sh" "$@" 2>&1 | tee "$LOG.out"
}

prepare_local_bundle() {
  mkdir -p "$PROJECT_ROOT/dist/Tower.app/Contents/MacOS"
  printf local > "$PROJECT_ROOT/dist/Tower.app/Contents/MacOS/Tower"
  chmod +x "$PROJECT_ROOT/dist/Tower.app/Contents/MacOS/Tower"
  printf '%s\n' '<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>ai.yonyon.tower</string><key>CFBundleExecutable</key><string>Tower</string></dict></plist>' \
    > "$PROJECT_ROOT/dist/Tower.app/Contents/Info.plist"
}

test_default_uses_local_bundle() {
  prepare_local_bundle
  run_install
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  assert_not_contains 'gh ' "$LOG"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_artifact_uses_successful_main_run_and_verifies_before_install() {
  run_install --from-artifact
  assert_contains 'gh api repos/yonatangross/tower/actions/workflows/release-app.yml/runs?branch=main&event=push&status=success&per_page=1' "$LOG"
  assert_contains 'gh run download 123 --repo yonatangross/tower --name tower-app-deadbeef --dir' "$LOG"
  assert_contains 'ditto -x -k' "$LOG"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  rm -rf "$INSTALLED"
}

test_artifact_rejects_missing_successful_main_run() {
  TOWER_TEST_NO_RUN=1
  if run_install --from-artifact; then
    fail 'expected missing workflow run to fail'
  fi
  TOWER_TEST_NO_RUN=0
  assert_not_contains 'ditto ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
}

test_release_downloads_requested_tag() {
  run_install --from-release v1.2.3
  assert_contains 'gh release download v1.2.3 --repo yonatangross/tower --pattern Tower.app.zip --pattern Tower.app.zip.sha256 --dir' "$LOG"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  rm -rf "$INSTALLED"
}

test_destination_stays_in_sandbox() {
  prepare_local_bundle
  # Use an empty home as a second boundary if the destination hook breaks.
  HOME="$TEST_ROOT/empty-home" TOWER_TEST_REAL_RM=1 run_install
  assert_contains "cp -R $PROJECT_ROOT/dist/Tower.app $INSTALLED/.tower-install." "$LOG"
  assert_contains "mv $INSTALLED/.tower-install." "$LOG"
  assert_contains "rm -rf $INSTALLED/.tower-install." "$LOG"
  assert_not_contains "$TEST_ROOT/empty-home/Applications" "$LOG"
  assert_not_contains "$HOME/Applications" "$LOG"
}

test_bad_checksum_stops_before_app_processes() {
  printf tampered >> "$FIXTURES/Tower.app.zip"
  if run_install --from-artifact; then
    fail 'expected checksum mismatch to fail'
  fi
  assert_not_contains 'ditto ' "$LOG"
  assert_not_contains 'pkill ' "$LOG"
}

test_env_install_from_artifact_matches_flag() {
  TOWER_INSTALL_FROM=artifact
  run_install
  TOWER_INSTALL_FROM=""
  assert_contains 'gh api repos/yonatangross/tower/actions/workflows/release-app.yml/runs?' "$LOG"
  assert_contains 'gh run download 123' "$LOG"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  rm -rf "$INSTALLED"
}

test_env_install_from_rejects_unknown_source() {
  TOWER_INSTALL_FROM=bogus
  if run_install; then
    fail 'expected unknown TOWER_INSTALL_FROM to fail'
  fi
  TOWER_INSTALL_FROM=""
  assert_not_contains 'gh ' "$LOG"
  assert_not_contains 'ditto ' "$LOG"
}

test_artifact_is_resigned_with_tower_dev() {
  TOWER_TEST_IDENTITY=1
  run_install --from-artifact
  TOWER_TEST_IDENTITY=0
  assert_contains "codesign --force --timestamp=none --sign 0123456789012345678901234567890123456789 $TEST_ROOT/tower-install." "$LOG"
  assert_contains "/unpacked/Tower.app" "$LOG"
  # Signed before it first runs, so the first launch already carries the stable requirement.
  sign_line="$(grep -n '^codesign ' "$LOG" | head -1 | cut -d: -f1)"
  open_line="$(grep -n '^open ' "$LOG" | head -1 | cut -d: -f1)"
  [ "$sign_line" -lt "$open_line" ] || fail "expected codesign before open (codesign $sign_line, open $open_line)"
  rm -rf "$INSTALLED"
}

test_artifact_keeps_its_signature_without_identity() {
  run_install --from-artifact
  assert_contains 'security find-identity -v -p codesigning' "$LOG"
  assert_not_contains 'codesign --force' "$LOG"
  assert_contains 'codesign --verify --deep --strict' "$LOG"
  rm -rf "$INSTALLED"
}

test_local_bundle_is_not_resigned() {
  prepare_local_bundle
  TOWER_TEST_IDENTITY=1
  run_install
  TOWER_TEST_IDENTITY=0
  assert_not_contains 'codesign --force' "$LOG"
  assert_contains 'codesign --verify --deep --strict' "$LOG"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_local_install_preserves_tower_dev() {
  local dest="$INSTALLED/Tower.app" src="$PROJECT_ROOT/dist/Tower.app"
  prepare_local_bundle
  mkdir -p "$INSTALLED"
  cp -R "$src" "$dest"
  echo 'Authority=Tower Dev' > "$dest/signature"
  touch "$dest/original"
  if TOWER_TEST_REAL_RM=1 run_install; then fail "installed ad hoc over Tower Dev"; fi
  assert_not_contains 'pkill ' "$LOG"
  assert_file "$dest/original"
  cp "$dest/signature" "$src/signature"
  touch "$src/invalid"
  if TOWER_TEST_REAL_RM=1 run_install; then fail "accepted broken signature"; fi
  assert_contains "codesign --verify --deep --strict $INSTALLED/.tower-install." "$LOG"
  assert_not_contains 'pkill ' "$LOG"
  assert_file "$dest/original"
  rm "$src/invalid"
  TOWER_TEST_REAL_RM=1 run_install
  assert_not_file "$dest/original"
  assert_file "$dest/Contents/MacOS/Tower"
  assert_not_contains 'codesign --force' "$LOG"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_failed_replacement_keeps_previous_app() {
  local dest="$INSTALLED/Tower.app" fault
  prepare_local_bundle
  mkdir -p "$INSTALLED"
  cp -R "$PROJECT_ROOT/dist/Tower.app" "$dest"
  printf original > "$dest/Contents/MacOS/Tower"
  for fault in copy swap launch restore; do
    if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE="$fault" run_install; then
      fail "install succeeded despite $fault failure"
    fi
    case "$fault" in
      copy)
        assert_contains "cp -R $PROJECT_ROOT/dist/Tower.app $INSTALLED/.tower-install." "$LOG"
        assert_not_contains 'pkill ' "$LOG" ;;
      swap)
        assert_contains "mv $dest $INSTALLED/.tower-install." "$LOG"
        assert_contains "/previous.app $dest" "$LOG"
        assert_not_contains 'open ' "$LOG" ;;
      launch)
        assert_contains "open $dest" "$LOG"
        assert_contains "/previous.app $dest" "$LOG" ;;
      restore)
        assert_contains "Restore the previous app from $INSTALLED/.tower-install." "$LOG.out"
        assert_not_file "$dest"
        [ "$(cat "$INSTALLED"/.tower-install.*/previous.app/Contents/MacOS/Tower)" = original ] ||
          fail "lost backup when restore failed"
        continue ;;
    esac
    [ "$(cat "$dest/Contents/MacOS/Tower")" = original ] || fail "lost app after $fault failure"
    [ -z "$(find "$INSTALLED" -name '.tower-install.*' -print)" ] || fail "staging folder left after $fault"
  done
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

prepare_replacement() {
  prepare_local_bundle
  mkdir -p "$INSTALLED"
  cp -R "$PROJECT_ROOT/dist/Tower.app" "$INSTALLED/Tower.app"
  touch "$INSTALLED/Tower.app/original"
}

test_signal_stops_replacement_before_restore() {
  local signal="$1" expected="$2" rc=0
  prepare_replacement
  TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE="$signal" run_install || rc=$?
  [ "$rc" = "$expected" ] || fail "expected installer to handle SIG$signal, got $rc"
  assert_contains 'sleep 3' "$LOG"
  assert_not_file "$LOG.running"
  assert_not_contains 'moved running app' "$LOG"
  assert_file "$INSTALLED/Tower.app/original"
  assert_contains "Open it yourself at $INSTALLED/Tower.app" "$LOG.out"
  [ "$(grep -c '^open ' "$LOG")" = 1 ] || fail "reopened restored app"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_running_replacement_keeps_its_files() {
  prepare_replacement
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=stuck_new run_install; then fail "ignored hangup"; fi
  assert_file "$LOG.running"
  assert_not_contains 'moved running app' "$LOG"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  assert_file "$INSTALLED"/.tower-install.*/previous.app/original
  assert_contains 'The backup was kept.' "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_early_exit_explains_another_copy() {
  prepare_replacement
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=exited run_install; then fail "missed exit"; fi
  assert_contains 'Another Tower may be running from another folder. Quit it and try again.' "$LOG.out"
  assert_file "$INSTALLED/Tower.app/original"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_failed_first_install_explains_removal() {
  prepare_local_bundle
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=launch run_install; then fail "accepted failed launch"; fi
  assert_not_file "$INSTALLED/Tower.app"
  assert_contains "The first install failed. The app was removed from $INSTALLED/Tower.app" "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_waits_for_old_process_before_swap() {
  local stopped moved
  prepare_replacement
  TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=slow run_install
  assert_file "$LOG.running"
  assert_not_contains 'moved running app' "$LOG"
  assert_not_contains 'Restored the previous app' "$LOG.out"
  assert_contains 'old process exited' "$LOG"
  stopped="$(grep -n '^old process exited' "$LOG" | cut -d: -f1)"
  moved="$(grep -nF "mv $INSTALLED/Tower.app " "$LOG" | cut -d: -f1)"
  [ "$stopped" -lt "$moved" ] || fail "moved old app before it quit"
  assert_contains '/discard.app' "$LOG"
  assert_not_file "$INSTALLED/Tower.app/original"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_old_process_timeout_keeps_original() {
  prepare_replacement
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=stuck_old run_install; then fail "replaced running app"; fi
  assert_file "$INSTALLED/Tower.app/original"
  assert_not_contains 'mv ' "$LOG"
  assert_not_contains 'open ' "$LOG"
  assert_contains 'The installed app is unchanged.' "$LOG.out"
  [ "$(grep -c '^sleep 0.25$' "$LOG")" = 12 ] || fail "expected bounded wait"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_interrupted_swap_reports_backup_first() {
  local backup="$INSTALLED/.tower-install.powerloss/previous.app"
  mkdir -p "$backup"
  touch "$backup/original"
  if TOWER_TEST_REAL_RM=1 run_install --from-artifact; then fail "ignored previous backup"; fi
  assert_contains "$backup" "$LOG.out"
  assert_file "$backup/original"
  assert_not_file "$INSTALLED/Tower.app"
  [ ! -s "$LOG" ] || fail "started work before reporting previous backup"
  rm -rf "$INSTALLED"
}

# v0.1 rename: a pre-v0.1 install runs HQClaudeLimits under the old bundle id.
legacy_install() {
  mkdir -p "$INSTALLED/Tower.app/Contents/MacOS"
  printf '%s\n' '#!/usr/bin/env bash' \
    'echo "legacy $*" >> "$TOWER_TEST_LOG"' \
    'if [ "$#" = 1 ]; then echo "start at login: ${TOWER_TEST_LEGACY_LOGIN:-disabled}"; fi' \
    > "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits"
  chmod +x "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits"
  legacy_plist "$INSTALLED/Tower.app"
}

legacy_plist() {
  local plist="$1/Contents/Info.plist"
  plutil -create xml1 "$plist"
  plutil -insert CFBundleIdentifier -string ai.yonatan-hq.claude-limits "$plist"
  plutil -insert CFBundleExecutable -string HQClaudeLimits "$plist"
}

# The new build in these tests is a script, so `login-item on` is recorded, not run.
prepare_scripted_bundle() {
  prepare_local_bundle
  printf '%s\n' '#!/usr/bin/env bash' 'echo "tower $*" >> "$TOWER_TEST_LOG"' \
    > "$PROJECT_ROOT/dist/Tower.app/Contents/MacOS/Tower"
  chmod +x "$PROJECT_ROOT/dist/Tower.app/Contents/MacOS/Tower"
}

test_legacy_login_item_moves_to_the_new_id() {
  legacy_install
  prepare_scripted_bundle
  TOWER_TEST_REAL_RM=1 TOWER_TEST_LEGACY_LOGIN=ENABLED run_install
  assert_contains 'legacy login-item off' "$LOG"
  assert_contains 'tower login-item on' "$LOG"
  off_line="$(grep -n '^legacy login-item off' "$LOG" | cut -d: -f1)"
  on_line="$(grep -n '^tower login-item on' "$LOG" | cut -d: -f1)"
  [ "$off_line" -lt "$on_line" ] || fail "expected the old item off before the new one on"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_legacy_login_item_left_off_stays_off() {
  legacy_install
  prepare_scripted_bundle
  TOWER_TEST_REAL_RM=1 run_install
  assert_contains 'legacy login-item' "$LOG"
  assert_not_contains 'legacy login-item off' "$LOG"
  assert_not_contains 'tower login-item on' "$LOG"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_foreign_tower_app_is_never_replaced() {
  mkdir -p "$INSTALLED/Tower.app/Contents/MacOS"
  plutil -create xml1 "$INSTALLED/Tower.app/Contents/Info.plist"
  plutil -insert CFBundleIdentifier -string com.example.git-client "$INSTALLED/Tower.app/Contents/Info.plist"
  prepare_local_bundle
  if run_install; then
    fail 'expected a foreign Tower.app to stop the install'
  fi
  assert_not_contains 'pkill ' "$LOG"
  assert_not_contains 'rm ' "$LOG"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_process_match_is_anchored_to_the_install_path() {
  local PROCESS_ROOT="$TEST_ROOT/Apps (test) [1].+" uid line pattern legacy
  local INSTALLED="$PROCESS_ROOT"
  uid="$(id -u)"
  prepare_local_bundle
  run_install
  # Replay the actual filters against synthetic command lines. Neither
  # signaling nor polling should see another user's or another tree's app.
  legacy="Limits.app/Contents/MacOS/HQClaudeLimits"
  assert_contains "pkill -U $uid -f ^" "$LOG"
  assert_contains "pgrep -U $uid -f ^" "$LOG"
  while IFS= read -r line; do
    case "$line" in
      "pkill -U $uid -f "^*|"pgrep -U $uid -f "^*) pattern=${line#* -f } ;;
      *) fail "unscoped process lookup: $line" ;;
    esac
    if printf '%s\n' "/other/$legacy" "$INSTALLED/archive/$legacy" \
        "editor $INSTALLED/$legacy" "$INSTALLED/TowerXapp/Contents/MacOS/Tower" \
        "$INSTALLED/Tower.app/Contents/MacOS/TowerHelper" | grep -Eq -- "$pattern"; then
      fail "matched unrelated process: $line"
    fi
    if [[ "$pattern" == */MacOS/HQClaudeLimits* ]]; then
      echo "$INSTALLED/$legacy" | grep -Eq -- "$pattern" || fail "missed sibling: $line"
    fi
  done < <(grep -E '^(pkill|pgrep) ' "$LOG")
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_legacy_cli_link_is_repointed() {
  local link="$TEST_ROOT/link/tower" other="$TEST_ROOT/link/other"
  mkdir -p "$TEST_ROOT/link"
  ln -s "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits" "$link"
  ln -s /usr/bin/true "$other"
  prepare_local_bundle
  TOWER_TEST_LINK="$link" run_install
  [ "$(readlink "$link")" = "$INSTALLED/Tower.app/Contents/MacOS/Tower" ] || fail "link not repointed: $(readlink "$link")"
  TOWER_TEST_LINK="$other" run_install
  [ "$(readlink "$other")" = /usr/bin/true ] || fail "an unrelated link was changed"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED" "$TEST_ROOT/link"
}

# A sibling bundle from before v0.1 (executable HQClaudeLimits) whose binary is a
# logger: running it records the arguments, so a test sees "login-item off".
make_sibling() {
  local bundle="$INSTALLED/$1"
  /bin/mkdir -p "$bundle/Contents/MacOS"
  printf '%s\n' '#!/usr/bin/env bash' \
    "echo \"sibling $1 \$*\" >> \"\$TOWER_TEST_LOG\"" > "$bundle/Contents/MacOS/HQClaudeLimits"
  chmod +x "$bundle/Contents/MacOS/HQClaudeLimits"
  legacy_plist "$bundle"
  printf 'kept\n' > "$bundle/Contents/marker"
}

test_unverified_old_app() {
  local kind="$1" fault="$2" bundle exe
  prepare_scripted_bundle
  if [ "$kind" = installed ]; then
    legacy_install
    bundle="$INSTALLED/Tower.app"
  else
    make_sibling "Limits.app"
    bundle="$INSTALLED/Limits.app"
  fi
  exe="$bundle/Contents/MacOS/HQClaudeLimits"
  touch "$bundle/original"
  case "$fault" in
    id) plutil -replace CFBundleIdentifier -string ai.yonatan-hq.claude-limits.other "$bundle/Contents/Info.plist" ;;
    declared) plutil -replace CFBundleExecutable -string Other "$bundle/Contents/Info.plist" ;;
    link) mv "$bundle" "$INSTALLED/other"; ln -s "$INSTALLED/other" "$bundle" ;;
    binary) mv "$exe" "$exe.real"; ln -s "$exe.real" "$exe" ;;
    nonexec) chmod -x "$exe" ;;
    signature) touch "$bundle/invalid" ;;
    other) echo 'Authority=Other' > "$bundle/signature" ;;
    unavailable) echo 'Authority=(unavailable)' > "$bundle/signature" ;;
    unreadable) touch "$bundle/unreadable" ;;
  esac
  if [ "$kind" = installed ]; then
    if TOWER_TEST_REAL_RM=1 run_install; then fail "replaced unverified destination ($fault)"; fi
    assert_not_contains 'pkill ' "$LOG"
    assert_not_contains 'open ' "$LOG"
    assert_contains "Quit Tower. Move $bundle to another folder." "$LOG.out"
  else
    TOWER_TEST_REAL_RM=1 run_install
    assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  fi
  assert_not_contains 'legacy login-item' "$LOG"
  assert_not_contains 'sibling Limits.app login-item' "$LOG"
  assert_not_contains 'tower login-item on' "$LOG"
  assert_not_contains "mv $bundle " "$LOG"
  assert_contains 'System Settings' "$LOG.out"
  assert_contains 'Login Items' "$LOG.out"
  assert_file "$bundle/original"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_last_login_check() {
  local fault="$1" app="$INSTALLED/Tower.app"
  legacy_install
  prepare_scripted_bundle
  touch "$app/original"
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE="$fault" TOWER_TEST_LEGACY_LOGIN=ENABLED run_install; then
    fail "accepted $fault"
  fi
  assert_file "$app/original"
  assert_not_contains 'tower login-item on' "$LOG"
  if [ "$fault" = changed_stop ]; then
    assert_contains 'pkill ' "$LOG"
    assert_not_contains 'legacy login-item' "$LOG"
    assert_not_contains "mv $app " "$LOG"
    assert_not_contains 'open ' "$LOG"
  else
    assert_contains "open $app" "$LOG"
    assert_contains 'legacy login-item on' "$LOG"
    assert_not_contains 'moved running app' "$LOG"
    assert_contains "Restored the previous app. Open it yourself at $app." "$LOG.out"
  fi
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_current_install_advice() {
  prepare_replacement
  touch "$INSTALLED/Tower.app/invalid"
  if run_install; then fail "accepted damaged current app"; fi
  assert_contains "Quit Tower. Move $INSTALLED/Tower.app to another folder." "$LOG.out"
  assert_not_contains 'Login Items' "$LOG.out"
  assert_file "$INSTALLED/Tower.app/original"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_changed_during_login() {
  local when="$1" bundle="$INSTALLED/Tower.app" marker=invalid
  prepare_scripted_bundle
  if [ "$when" = sibling ] || [ "$when" = sibling_signer ]; then
    make_sibling "Limits.app"
    bundle="$INSTALLED/Limits.app"
    if [ "$when" = sibling_signer ]; then
      marker=signature
      echo 'echo "Authority=Other" > "$TOWER_TEST_INSTALLED/Limits.app/signature"' >> "$bundle/Contents/MacOS/HQClaudeLimits"
    else
      echo 'touch "$TOWER_TEST_INSTALLED/Limits.app/invalid"' >> "$bundle/Contents/MacOS/HQClaudeLimits"
    fi
    TOWER_TEST_REAL_RM=1 run_install
    assert_contains 'sibling Limits.app login-item off' "$LOG"
    assert_not_contains 'tower login-item on' "$LOG"
  else
    legacy_install
    cat >> "$bundle/Contents/MacOS/HQClaudeLimits" <<'MOCK'
if [ "${2:-query}" = "$TOWER_TEST_CHANGE" ]; then
  touch "$TOWER_TEST_INSTALLED/Tower.app/invalid"
fi
MOCK
    if TOWER_TEST_CHANGE="$when" TOWER_TEST_REAL_RM=1 TOWER_TEST_LEGACY_LOGIN=ENABLED run_install; then
      fail "changed during $when"
    fi
    if [ "$when" = query ]; then assert_not_contains 'legacy login-item off' "$LOG"; fi
    assert_not_contains 'legacy login-item on' "$LOG"
    assert_not_contains 'open ' "$LOG"
  fi
  assert_file "$bundle/$marker"
  assert_not_contains "mv $bundle " "$LOG"
  assert_contains 'Login Items' "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_changed_backup() {
  local fault="$1"
  prepare_replacement
  if TOWER_TEST_FAILURE="$fault" TOWER_TEST_REAL_RM=1 run_install; then
    [ "$fault" = changed_backup ] || fail "ignored failed swap"
  else
    [ "$fault" = changed_recovery ] || fail "failed successful swap"
  fi
  assert_file "$INSTALLED"/.tower-install.*/previous.app/invalid
  assert_not_contains '/previous.app ' "$LOG"
  assert_contains 'previous.app to another folder before trying again' "$LOG.out"
  assert_not_contains 'Login Items' "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_changed_copy() {
  local fault="$1"
  legacy_install
  prepare_scripted_bundle
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_LEGACY_LOGIN=ENABLED TOWER_TEST_FAILURE="$fault" run_install; then
    fail "ignored $fault"
  fi
  assert_contains 'legacy login-item off' "$LOG"
  assert_not_contains 'open ' "$LOG"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits"
  if [ "$fault" = changed_restore ]; then
    assert_not_contains 'legacy login-item on' "$LOG"
    assert_contains 'Login Items' "$LOG.out"
  else
    assert_contains 'legacy login-item on' "$LOG"
  fi
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_legacy_login_query_is_bounded() {
  local started
  legacy_install
  prepare_scripted_bundle
  printf '%s\n' '#!/bin/bash' 'exec /bin/sleep 6' > "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits"
  started=$SECONDS
  TOWER_TEST_REAL_RM=1 TOWER_SIBLING_TIMEOUT=1 run_install
  [ $((SECONDS - started)) -lt 5 ] || fail "unbounded legacy login query"
  assert_contains 'Could not check start at login' "$LOG.out"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/Tower"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_legacy_login_changes_are_bounded_on_rollback() {
  local started
  legacy_install
  prepare_scripted_bundle
  printf '%s\n' '#!/bin/bash' \
    'if [ "$#" = 1 ]; then echo ENABLED; exit 0; fi' \
    'echo "legacy $*" >> "$TOWER_TEST_LOG"' \
    'exec /bin/sleep 6' > "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits"
  started=$SECONDS
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=swap TOWER_SIBLING_TIMEOUT=1 run_install; then
    fail "ignored failed swap"
  fi
  [ $((SECONDS - started)) -lt 6 ] || fail "unbounded legacy login changes"
  assert_contains 'legacy login-item off' "$LOG"
  assert_contains 'legacy login-item on' "$LOG"
  assert_contains 'Could not restore start at login' "$LOG.out"
  assert_file "$INSTALLED/Tower.app/Contents/MacOS/HQClaudeLimits"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

test_sibling_alone_can_block_the_swap() {
  prepare_local_bundle
  make_sibling "Limits.app"
  if TOWER_TEST_REAL_RM=1 TOWER_TEST_FAILURE=stuck_sibling run_install; then
    fail "ignored running sibling"
  fi
  assert_contains "pgrep -U $(id -u) -f ^" "$LOG"
  assert_contains "legacy app stopped" "$LOG.out"
  assert_not_contains 'mv ' "$LOG"
  assert_not_contains 'open ' "$LOG"
  assert_file "$INSTALLED/Limits.app/Contents/marker"
  assert_not_file "$INSTALLED/Tower.app"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

# #14: a rollback copy the user kept under a name of their own is never deleted.
# It stays where it is, and its login item is turned off.
test_user_named_backup_is_kept_and_unregistered() {
  prepare_local_bundle
  make_sibling "Tower-c73b9ed.app"
  run_install
  assert_file "$INSTALLED/Tower-c73b9ed.app/Contents/marker"
  assert_contains "sibling Tower-c73b9ed.app login-item off" "$LOG"
  assert_not_contains "rm -rf $INSTALLED/Tower-c73b9ed.app" "$LOG"
  assert_contains "kept $INSTALLED/Tower-c73b9ed.app" "$LOG.out"
  assert_contains "==> re-registering login item at $INSTALLED/Tower.app" "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

# #14: a copy under a name Tower shipped as is moved aside, not deleted.
test_renamed_leftover_moves_aside() {
  prepare_local_bundle
  make_sibling "Limits.app"
  run_install
  assert_not_file "$INSTALLED/Limits.app"
  moved="$(/usr/bin/find "$INSTALLED/.tower-replaced" -maxdepth 1 -name 'Limits-*.app' -print)"
  [ -n "$moved" ] || fail "expected Limits.app under $INSTALLED/.tower-replaced"
  assert_file "$moved/Contents/marker"
  assert_contains "sibling Limits.app login-item off" "$LOG"
  assert_contains "moved stale bundle aside: $INSTALLED/Limits.app -> $moved" "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

# #14 (b88): the first pre-v0.1 build has no login-item verb and would start the
# old app and never exit. The install must not hang on it.
test_sibling_that_never_answers_does_not_hang_the_install() {
  prepare_local_bundle
  make_sibling "Limits.app"
  printf '%s\n' '#!/usr/bin/env bash' 'exec /bin/sleep 30' > "$INSTALLED/Limits.app/Contents/MacOS/HQClaudeLimits"
  started=$SECONDS
  TOWER_SIBLING_TIMEOUT=1 run_install
  [ $((SECONDS - started)) -lt 15 ] || fail "install waited on a sibling that never answers"
  assert_not_file "$INSTALLED/Limits.app"
  assert_contains "could not turn off the login item of $INSTALLED/Limits.app" "$LOG.out"
  rm -rf "$PROJECT_ROOT/dist" "$INSTALLED"
}

for kind in installed sibling; do
  for fault in id declared link binary nonexec signature other unavailable unreadable; do
    test_unverified_old_app "$kind" "$fault"
  done
done
test_current_install_advice
test_last_login_check changed_stop
test_last_login_check changed_login
echo 'PASS: verified signers, post-stop query and rollback after final login check'
test_changed_copy changed_restore
test_changed_copy changed_launch
for when in query off sibling sibling_signer; do test_changed_during_login "$when"; done
test_changed_backup changed_backup
test_changed_backup changed_recovery
echo 'PASS: unverified legacy apps left alone and changed copies checked before launch or login restore'
test_sibling_alone_can_block_the_swap
test_legacy_login_query_is_bounded
test_legacy_login_changes_are_bounded_on_rollback
test_signal_stops_replacement_before_restore HUP 129
test_signal_stops_replacement_before_restore INT 130
test_signal_stops_replacement_before_restore TERM 143
test_running_replacement_keeps_its_files
test_early_exit_explains_another_copy
test_failed_first_install_explains_removal
test_waits_for_old_process_before_swap
test_old_process_timeout_keeps_original
test_interrupted_swap_reports_backup_first
test_default_uses_local_bundle
test_local_install_preserves_tower_dev
test_failed_replacement_keeps_previous_app
test_sibling_that_never_answers_does_not_hang_the_install
test_user_named_backup_is_kept_and_unregistered
test_renamed_leftover_moves_aside
test_legacy_login_item_moves_to_the_new_id
test_legacy_login_item_left_off_stays_off
test_foreign_tower_app_is_never_replaced
test_process_match_is_anchored_to_the_install_path
test_legacy_cli_link_is_repointed
test_artifact_uses_successful_main_run_and_verifies_before_install
test_artifact_is_resigned_with_tower_dev
test_artifact_keeps_its_signature_without_identity
test_local_bundle_is_not_resigned
test_artifact_rejects_missing_successful_main_run
test_release_downloads_requested_tag
test_env_install_from_artifact_matches_flag
test_env_install_from_rejects_unknown_source
test_bad_checksum_stops_before_app_processes
test_destination_stays_in_sandbox
echo 'PASS: install.sh artifact, release, checksum, env source, signing, and default behavior'
/bin/bash "$ROOT/scripts/test-install-guides.sh"
