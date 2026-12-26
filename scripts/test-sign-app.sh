#!/bin/bash
# Offline. Only copies in a temporary project see our simulated signing tools.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export HOME="$work/home" PATH="$work/bin:$PATH" LOG="$work/log"
unset TOWER_RS_ADHOC
installed="$HOME/Applications/Tower-rs.app"
output="$work/dist/Tower-rs.app"
build="$work/rust/scripts/build-app-rs.sh"
mkdir -p "$work/bin" "$work/scripts" "$work/rust/scripts" "$work/rust/target/release" "$output"
cp "$root/scripts/sign-app.sh" "$root/scripts/build-app.sh" "$work/scripts/"
cp "$root/rust/scripts/build-app-rs.sh" "$build"
touch "$work/rust/target/release/tower-rs"
chmod +x "$work/rust/target/release/tower-rs"
cat > "$work/bin/security" <<'MOCK'
#!/bin/bash
echo "security $*" >> "$LOG"
case "$KEY" in
  visible) echo '  1) 0123456789012345678901234567890123456789 "Tower Dev"' ;;
  denied) echo 'operation not permitted' >&2; exit 1 ;;
  *) echo '0 valid identities found' ;;
esac
MOCK
cat > "$work/bin/codesign" <<'MOCK'
#!/bin/bash
if [ "$1" = -dv ]; then
  if [ -e "$3/incomplete" ]; then echo 'bundle format unrecognized' >&2; exit 1; fi
  if [ -e "$3/unsigned" ]; then echo 'code object is not signed at all' >&2; exit 1; fi
  if [ -f "$3/signature" ]; then cat "$3/signature" >&2; else echo 'Signature=adhoc' >&2; fi
  exit "${INSPECT_FAIL:-0}"
else
  echo "codesign $*" >> "$LOG"
  if [ "${SIGN_FAIL:-0}" = 1 ]; then
    echo "Cannot sign with 0123456789012345678901234567890123456789" >&2
    exit 1
  fi
fi
MOCK
for tool in cargo swift swiftc xcrun xcode-select; do
  # shellcheck disable=SC2016
  printf '%s\n' '#!/bin/bash' 'echo "${0##*/}" >> "$LOG"' > "$work/bin/$tool"
done
printf '#!/bin/bash\necho ai.yonyon.tower\n' > "$work/bin/plutil"
chmod +x "$work/bin/"*
fail() { cat "$LOG" "$work/out" >&2; echo "FAIL: $*" >&2; exit 1; }
blocked() {
  : > "$LOG"
  if /bin/bash "$@" > "$work/out" 2>&1; then fail "accepted missing key"; fi
  grep -Fq 'cannot reach the signing key Tower Dev' "$work/out" || fail "missing guidance"
  [ "$(cat "$LOG")" = 'security find-identity -v -p codesigning' ] || fail "started building"
  [ -f "$output/keep" ] || fail "replaced output"
}

mkdir -p "$installed"
touch "$output/keep"
for signer in 'Authority=(unavailable)' 'Authority=Other' 'Signature size=1666'; do
  echo "$signer" > "$installed/signature"
  : > "$LOG"
  if KEY=missing /bin/bash "$build" --build > "$work/out" 2>&1; then fail "accepted $signer"; fi
  if [ "$signer" = 'Authority=Other' ]; then
    grep -Fq 'move the app aside and run again' "$work/out" || fail "missing recovery for another signer"
  fi
  [ ! -s "$LOG" ] && [ -f "$output/keep" ] || fail "continued after $signer"
done
echo 'Authority=Tower Dev' > "$installed/signature"
KEY=missing blocked "$build"
KEY=denied blocked "$build" --build
grep -Fq 'Could not look up signing identities.' "$work/out" || fail "lost lookup error"
if grep -Fq 'operation not permitted' "$work/out"; then fail "printed raw lookup error"; fi
grep -Fq 'Run this from a normal Terminal window.' "$work/out" || fail "missing Terminal guidance"
: > "$LOG"
if INSPECT_FAIL=1 KEY=missing /bin/bash "$build" --build > "$work/out" 2>&1; then fail "unreadable signature"; fi
[ ! -s "$LOG" ] && [ -f "$output/keep" ] || fail "continued after inspection failed"
mkdir -p "$work/signed"
cp -R "$installed" "$work/signed/Tower-rs.app"
if TOWER_RS_ADHOC=1 /bin/bash "$build" "$work/signed" > "$work/out" 2>&1; then fail "release replaced signed output"; fi
[ -f "$work/signed/Tower-rs.app/signature" ] || fail "removed signed output"
TOWER_RS_ADHOC=1 /bin/bash "$build" "$work/public" > "$work/out" 2>&1 || fail "public release"
[ "$(cat "$LOG")" = "codesign --force --sign - $work/public/Tower-rs.app" ] || fail "release used private key"
cp -R "$installed" "$HOME/Applications/Tower.app"
KEY=missing blocked "$work/scripts/build-app.sh"

# Supply the Swift inputs before the live-output cases so an unguarded
# builder reaches the simulated signing failure.
mkdir -p "$work/.build/release" "$work/Resources/AppIcon" "$work/Resources/StatusGlyph"
touch "$work/.build/release/Tower"
for art in AppIcon/AppIcon.icns StatusGlyph/TowerGlyph.png StatusGlyph/TowerGlyph@2x.png; do
  echo fixture > "$work/Resources/$art"
done

# Even a visible key can fail at signing. Reject a live destination before
# either builder removes the original, including through a directory symlink.
ln -s "$HOME/Applications" "$work/alias"
refuse_live_output() {
  local original="$1"
  shift
  touch "$original/keep"
  : > "$LOG"
  if KEY=visible SIGN_FAIL=1 /bin/bash "$@" > "$work/out" 2>&1; then fail "accepted live output"; fi
  [ -f "$original/keep" ] || fail "removed installed app"
  grep -Fq 'Cannot build directly in Applications' "$work/out" || fail "missing output guidance"
  [ ! -s "$LOG" ] || fail "started work on live output"
}
refuse_live_output "$installed" "$build" --build "$HOME/Applications"
refuse_live_output "$HOME/Applications/Tower.app" "$work/scripts/build-app.sh" "$work/alias"
# An ad hoc install has no Tower Dev signature to stop a release build.
echo 'Signature=adhoc' > "$installed/signature"
TOWER_RS_ADHOC=1 refuse_live_output "$installed" "$build" "$work/alias"
echo 'Authority=Tower Dev' > "$installed/signature"

: > "$LOG"
KEY=visible /bin/bash "$build" --build > "$work/out" 2>&1 || fail "key available"
grep -Fq 'Signing the app with Tower Dev.' "$work/out" || fail "missing signing notice"
if grep -Fq '0123456789012345678901234567890123456789' "$work/out"; then fail "printed fingerprint"; fi
[ "$(head -2 "$LOG")" = "$(printf 'security find-identity -v -p codesigning\ncargo')" ] || fail "preflight order"
grep -Fxq "codesign --force --timestamp=none --sign 0123456789012345678901234567890123456789 $output" "$LOG" || fail "wrong key"
: > "$LOG"
if KEY=visible SIGN_FAIL=1 /bin/bash "$build" > "$work/out" 2>&1; then fail "signer failed"; fi
grep -Fq 'Tower Dev signing failed.' "$work/out" || fail "missing signing error"
if grep -Fq '0123456789012345678901234567890123456789' "$work/out"; then fail "signer exposed fingerprint"; fi
if grep -Fq 'codesign --force --sign - ' "$LOG"; then fail "downgraded signature"; fi
[ ! -e "$output" ] || fail "failed Rust bundle left behind"
: > "$LOG"
if KEY=visible SIGN_FAIL=1 /bin/bash "$work/scripts/build-app.sh" > "$work/out" 2>&1; then fail "Swift signer failed"; fi
grep -q '^codesign --force' "$LOG" || fail "Swift never reached signing"
[ ! -e "$work/dist/Tower.app" ] || fail "failed Swift bundle left behind"
if TOWER_RS_ADHOC=1 SIGN_FAIL=1 /bin/bash "$build" > "$work/out" 2>&1; then fail "release signer failed"; fi
[ ! -e "$output" ] || fail "failed release bundle left behind"
for state in adhoc unsigned absent; do
  case "$state" in
    adhoc) echo 'Signature=adhoc' > "$installed/signature" ;;
    unsigned) touch "$installed/unsigned" ;;
    absent) rm -rf "$installed" ;;
  esac
  : > "$LOG"
  KEY=missing /bin/bash "$build" > "$work/out" 2>&1 || fail "$state install"
  grep -Fxq "codesign --force --sign - $output" "$LOG" || fail "lost ad hoc fallback"
done
rm -rf "$output"
mkdir -p "$output"
touch "$output/incomplete"
if KEY=missing /bin/bash "$build" --build > "$work/out" 2>&1; then fail "incomplete bundle"; fi
grep -Fq 'delete this folder and run again' "$work/out" || fail "no recovery for incomplete output"
[ -f "$output/incomplete" ] || fail "removed incomplete output"
echo "Signing preflight tests passed"
