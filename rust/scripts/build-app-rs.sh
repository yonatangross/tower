#!/usr/bin/env bash
# Assembles the Rust Tower as a real .app bundle. Modeled on scripts/build-app.sh:
# no Xcode, a hand-written Info.plist, the same signing rule. The bundle id carries
# .rs so the Swift app and the Rust app coexist during dogfooding; login items and
# privacy grants key off the bundle id, so the swap later is a deliberate
# re-registration, never a collision.
# Pass --build to run Cargo after the signing check, or omit it to bundle an existing binary.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST="$ROOT/rust"
build=0
if [ "${1:-}" = --build ]; then build=1; shift; fi
OUT="${1:-$ROOT/dist}"
APP_NAME="Tower-rs"
BIN_NAME="tower-rs"
BUNDLE_IDENTIFIER="ai.yonyon.tower.rs"
# The release version shown in Finder. rust/scripts/package-release.sh passes
# the tag's number; a plain local build stays on the line being prepared.
VERSION="${TOWER_RS_VERSION:-0.2.0}"
APP="$OUT/$APP_NAME.app"

# shellcheck source=scripts/sign-app.sh
. "$ROOT/scripts/sign-app.sh"
tower_check_build_output "$OUT"
if [ "${TOWER_RS_ADHOC:-0}" = 1 ]; then
  # Public packaging needs no private identity, but must never overwrite a signed app.
  tower_check_signatures "$APP"
  if [ "$TOWER_SIGN_REQUIRED" = 1 ]; then
    echo "Cannot replace a Tower Dev app with an ad hoc release. Choose another output directory." >&2
    exit 1
  fi
  TOWER_SIGN_HASH=""
else
  tower_sign_preflight "$HOME/Applications/$APP_NAME.app" "$APP"
fi
if [ "$build" = 1 ]; then
  (cd "$RUST" && cargo build --release --locked -p tower-cli)
fi

BUILD_SHA="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null | cut -c1-7 || true)"
[ -n "$BUILD_SHA" ] || BUILD_SHA="unknown"
if [ "$BUILD_SHA" != "unknown" ] && [ -n "$(git -C "$ROOT" status -s 2>/dev/null)" ]; then
  BUILD_SHA="$BUILD_SHA-dirty"
fi

BIN="$RUST/target/release/$BIN_NAME"
if [ ! -x "$BIN" ]; then
  echo "Run rust/scripts/build-app-rs.sh --build first (missing $BIN)" >&2
  exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/$BIN_NAME"

printf '%s\n' \
  '<?xml version="1.0" encoding="UTF-8"?>' \
  '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">' \
  '<plist version="1.0">' \
  '<dict>' \
  "  <key>CFBundleName</key><string>$APP_NAME</string>" \
  "  <key>CFBundleDisplayName</key><string>$APP_NAME</string>" \
  "  <key>CFBundleIdentifier</key><string>$BUNDLE_IDENTIFIER</string>" \
  "  <key>CFBundleExecutable</key><string>$BIN_NAME</string>" \
  '  <key>CFBundlePackageType</key><string>APPL</string>' \
  "  <key>CFBundleShortVersionString</key><string>$VERSION</string>" \
  "  <key>CFBundleVersion</key><string>$BUILD_SHA</string>" \
  '  <key>LSMinimumSystemVersion</key><string>14.0</string>' \
  '  <key>LSUIElement</key><true/>' \
  '  <key>NSHighResolutionCapable</key><true/>' \
  '</dict>' \
  '</plist>' \
  > "$APP/Contents/Info.plist"

if ! plutil -lint "$APP/Contents/Info.plist" >/dev/null 2>&1; then
  echo "   ERROR: Info.plist unparseable" >&2
  exit 1
fi

tower_sign_build "$APP"
signed="$TOWER_SIGNED"

echo ""
echo "Built: $APP (signature: ${signed:-none})"
echo "Run GUI: open \"$APP\""
echo "Run CLI: \"$APP/Contents/MacOS/$BIN_NAME\" status"
