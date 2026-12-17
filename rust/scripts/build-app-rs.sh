#!/usr/bin/env bash
# Assembles the Rust Tower as a real .app bundle. Modeled on scripts/build-app.sh:
# no Xcode, a hand-written Info.plist, the same signing rule. The bundle id carries
# .rs so the Swift app and the Rust app coexist during dogfooding; login items and
# privacy grants key off the bundle id, so the swap later is a deliberate
# re-registration, never a collision.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST="$ROOT/rust"
OUT="${1:-$ROOT/dist}"
APP_NAME="Tower-rs"
BIN_NAME="tower-rs"
BUNDLE_IDENTIFIER="ai.yonyon.tower.rs"
# The release version shown in Finder. rust/scripts/package-release.sh passes
# the tag's number; a plain local build stays on the line being prepared.
VERSION="${TOWER_RS_VERSION:-0.2.0}"
APP="$OUT/$APP_NAME.app"

BUILD_SHA="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null | cut -c1-7 || true)"
[ -n "$BUILD_SHA" ] || BUILD_SHA="unknown"
if [ "$BUILD_SHA" != "unknown" ] && [ -n "$(git -C "$ROOT" status -s 2>/dev/null)" ]; then
  BUILD_SHA="$BUILD_SHA-dirty"
fi

BIN="$RUST/target/release/$BIN_NAME"
if [ ! -x "$BIN" ]; then
  echo "==> cargo build --release first (missing $BIN)" >&2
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

# Signing follows the Swift app exactly: a stable self-signed "Tower Dev"
# identity when this machine has one, ad-hoc only as fallback. Without the
# stable identity every Rust rebuild changes the cdhash and orphaned the
# Tower-owned Keychain seats, making each dogfood rebuild look like a fresh
# login failure.
# shellcheck source=scripts/sign-app.sh
. "$ROOT/scripts/sign-app.sh"
if [ "${TOWER_RS_ADHOC:-0}" = "1" ]; then
  # A release artifact must not carry one machine's own identity.
  codesign --force --sign - "$APP"
  TOWER_SIGNED="ad-hoc"
else
  tower_sign_app "$APP" yes
fi
signed="$TOWER_SIGNED"

echo ""
echo "Built: $APP (signature: ${signed:-none})"
echo "Run GUI: open \"$APP\""
echo "Run CLI: \"$APP/Contents/MacOS/$BIN_NAME\" status"
