#!/bin/bash
# Builds and packages the Rust Tower for a release: dist/Tower-rs.app.zip and
# dist/Tower-rs.app.zip.sha256. Run from anywhere:
#
#   rust/scripts/package-release.sh [out-dir]
#
# TOWER_RS_VERSION   the version shown in Finder (default 0.2.0)
# TOWER_RS_SKIP_BUILD=1   reuse rust/target/release/tower-rs
#
# Signing is ad hoc on purpose, the same reality as the Swift release: no
# Developer ID identity exists and no signing secret is referenced anywhere in
# this repo, so the app is not notarized and macOS asks for "Open Anyway" once
# (README, "First launch"). If an identity is added later, sign with it in
# build-app-rs.sh and notarize here; nothing else changes.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:-$ROOT/dist}"
export TOWER_RS_VERSION="${TOWER_RS_VERSION:-0.2.0}"
APP="$OUT/Tower-rs.app"
ZIP="$OUT/Tower-rs.app.zip"

if [ "${TOWER_RS_SKIP_BUILD:-0}" != "1" ]; then
  echo "==> cargo build --release"
  (cd "$ROOT/rust" && cargo build --release --locked -p tower-cli)
fi

echo "==> assemble the bundle"
TOWER_RS_ADHOC=1 /bin/bash "$ROOT/rust/scripts/build-app-rs.sh" "$OUT"

echo "==> verify the ad hoc signature"
codesign --verify --deep --strict "$APP"
sig="$(codesign -dv "$APP" 2>&1 | sed -n 's/^Signature=//p' | head -1)"
[ "$sig" = "adhoc" ] || { echo "ERROR: expected an ad hoc signature, got '${sig:-none}'" >&2; exit 1; }

# The release carries no third-party product icons, only Tower's own binary.
if find "$APP" -name 'BrandMarks' | grep -q .; then
  echo "ERROR: release bundle contains BrandMarks/" >&2
  exit 1
fi

echo "==> zip and checksum"
rm -f "$ZIP" "$ZIP.sha256"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"
(cd "$OUT" && shasum -a 256 Tower-rs.app.zip > Tower-rs.app.zip.sha256)
(cd "$OUT" && shasum -a 256 -c Tower-rs.app.zip.sha256)

echo ""
echo "Packaged version $TOWER_RS_VERSION:"
ls -l "$ZIP" "$ZIP.sha256"
