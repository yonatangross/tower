#!/bin/bash
# Only exercise the guard. The stub assembler cannot emit an app or archive.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/rust/scripts" "$work/rust/target/release" "$work/bin"
cp "$root/rust/scripts/package-release.sh" "$work/rust/scripts/"
cat > "$work/bin/cargo" <<'STUB'
#!/bin/bash
if [ "${TOWER_BRAND_MARKS_DIR+x}" = x ]; then exit 79; fi
printf 'public binary' > target/release/tower-rs
STUB
chmod +x "$work/bin/cargo"
echo 'exit 77' > "$work/rust/scripts/build-app-rs.sh"
export PATH="$work/bin:$PATH"
export TOWER_BRAND_MARKS_DIR="$work/marks"
package() {
  result=0
  TOWER_RS_SKIP_BUILD="$1" bash "$work/rust/scripts/package-release.sh" "$work/out" > "$work/log" 2>&1 || result=$?
}
printf '\0.mark.example{display:block;--logo:url(data:image/svg+xml,%%01)}' > "$work/rust/target/release/tower-rs"
package 1
failed=0
if [ "$result" -ne 1 ] || ! grep -qi 'private' "$work/log"; then
  echo "Private binary reached the assembler"; failed=1
fi
package 0
if [ "$result" -ne 77 ]; then
  echo "Private artwork environment reached cargo"; failed=1
fi
# Simulate a changed binary between the build and the copy into the bundle.
cat > "$work/rust/scripts/build-app-rs.sh" <<'STUB'
#!/bin/bash
mkdir -p "$1/Tower-rs.app/Contents/MacOS"
printf 'private --logo:url(data:image/svg+xml,%%01)' > "$1/Tower-rs.app/Contents/MacOS/tower-rs"
STUB
printf '#!/bin/bash\nexit 78\n' > "$work/bin/codesign"
chmod +x "$work/bin/codesign"
package 0
if [ "$result" -ne 1 ] || ! grep -qi 'private' "$work/log"; then
  echo "Private bundle reached signature verification"; failed=1
fi
exit "$failed"
