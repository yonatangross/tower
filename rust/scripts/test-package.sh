#!/bin/bash
# Smoke test for the packaged Rust app: unzip what a user would download and
# prove it is a real, signed, runnable bundle.
#
#   rust/scripts/test-package.sh [dist-dir]     (default: ./dist, after package-release.sh)
#
# Runs the unzipped binary against the INVENTED demo store only. It reads no
# Keychain item, no preference and no network.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DIST="${1:-$ROOT/dist}"
WANT_VERSION="${TOWER_RS_VERSION:-0.2.0}"
ZIP="$DIST/Tower-rs.app.zip"

pass=0
check() { # description, then a command that must succeed
  local what="$1"; shift
  if "$@" >/dev/null 2>&1; then pass=$((pass + 1)); echo "ok   $what"; else echo "FAIL $what" >&2; exit 1; fi
}

[ -f "$ZIP" ] && [ -f "$ZIP.sha256" ] || { echo "FAIL: $ZIP or its .sha256 is missing (run package-release.sh)" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/tower-package-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

check "checksum file verifies the zip" bash -c "cd '$DIST' && shasum -a 256 -c Tower-rs.app.zip.sha256"
ditto -x -k "$ZIP" "$WORK"
APP="$WORK/Tower-rs.app"
PLIST="$APP/Contents/Info.plist"
BIN="$APP/Contents/MacOS/tower-rs"

check "Info.plist is valid" plutil -lint "$PLIST"
check "bundle id is ai.yonyon.tower.rs" test "$(plutil -extract CFBundleIdentifier raw "$PLIST")" = "ai.yonyon.tower.rs"
check "version is $WANT_VERSION" test "$(plutil -extract CFBundleShortVersionString raw "$PLIST")" = "$WANT_VERSION"
check "menu bar app (LSUIElement)" test "$(plutil -extract LSUIElement raw "$PLIST")" = "true"
check "executable named by the plist exists" test -x "$APP/Contents/MacOS/$(plutil -extract CFBundleExecutable raw "$PLIST")"
check "signature verifies" codesign --verify --deep --strict "$APP"
check "signature is ad hoc" bash -c "codesign -dv '$APP' 2>&1 | grep -q '^Signature=adhoc'"
check "no BrandMarks in the zip" bash -c "! unzip -l '$ZIP' | grep -q BrandMarks/"
check "binary is arm64" bash -c "lipo -archs '$BIN' | grep -qw arm64"

python3 "$ROOT/scripts/demo-store.py" "$WORK/store" --pi >/dev/null
export TOWER_DEMO=1 TOWER_SUPPORT_DIR="$WORK/store"
check "tower-rs status runs on the demo store" bash -c "'$BIN' status | grep -q claude"
check "tower-rs mcp lists tower_status" bash -c "printf '%s\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}' | '$BIN' mcp | grep -q tower_status"

echo "all $pass package checks passed"
