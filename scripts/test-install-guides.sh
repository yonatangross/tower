#!/bin/bash
# Run the published first-install blocks verbatim, including error handling.
# Only fixture commands and a short list of system utilities are on PATH.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/tower-guides.XXXXXX")"
trap 'rm -rf "$work"' EXIT
bin="$work/bin"
mkdir "$bin"
for tool in /bin/{mkdir,mv,rm} /usr/bin/{grep,mktemp,plutil,shasum}; do
  ln -s "$tool" "$bin/"
done

cat > "$bin/mock" <<'MOCK'
#!/bin/bash
set -eu
name=${0##*/}
echo "$name $*" >> "$LOG"
case "$name" in
  gh)
    if [ "$2" = list ]; then echo v0.2.0; exit 0; fi
    [ "$2" = download ] || exit 10
    echo fixture > Tower-rs.app.zip
    if [ "$FAULT" != missing ]; then
      shasum -a 256 Tower-rs.app.zip > Tower-rs.app.zip.sha256
    fi
    if [ "$FAULT" = corrupt ]; then echo changed >> Tower-rs.app.zip; fi ;;
  git)
    [ "$1" = clone ] || exit 11
    mkdir -p "${3:-tower}/rust/scripts"
    /bin/cp "$0" "${3:-tower}/rust/scripts/build-app-rs.sh" ;;
  ditto|build-app-rs.sh)
    bundle="${!#}/Tower-rs.app"
    mkdir -p "$bundle/Contents/MacOS"
    echo partial > "$bundle/Contents/marker"
    if [ "$FAULT" = partial ]; then echo "partial bundle" >> "$LOG"; exit 12; fi
    id=ai.yonyon.tower.rs
    if [ "$FAULT" = foreign ]; then id=example.other; fi
    plutil -create xml1 "$bundle/Contents/Info.plist"
    plutil -insert CFBundleIdentifier -string "$id" "$bundle/Contents/Info.plist"
    /bin/cp "$0" "$bundle/Contents/MacOS/tower-rs" ;;
  codesign)
    [ "$*" = "--verify --deep --strict ${!#}" ] || exit 13
    [ "${!#}" != "$HOME/Applications/Tower-rs.app" ] || exit 14
    [ "$FAULT" != signature ] || exit 15 ;;
  ln) [ "$FAULT" != link ] || exit 16; /bin/ln "$@" ;;
  tower-rs|open)
    [ "$FAULT" != check ] || exit 17
    if [ "$1" = mcp ]; then read -r request; echo tower_status; fi ;;
  install.sh)
    [ "$*" = "--from-release v0.1.4" ] || exit 18
    mkdir -p "$HOME/Applications/Tower.app/Contents/MacOS"
    /bin/cp "$0" "$HOME/Applications/Tower.app/Contents/MacOS/Tower" ;;
  *) exit 19 ;;
esac
MOCK
chmod +x "$bin/mock"
for tool in gh git ditto codesign ln open; do cp "$bin/mock" "$bin/$tool"; done

fail() {
  cat "$LOG" "$home/output" >&2
  echo "FAIL: $guide $fault: $*" >&2
  exit 1
}

extract() {
  awk -v heading="$2" '$0 == heading { found=1 } found && /^```bash$/ { body=1; next }
    body && /^```$/ { exit } body { print }' "$repo/$1" > "$work/$3"
  [ -s "$work/$3" ] || { echo "Missing guide block in $1" >&2; exit 1; }
  /bin/bash -n "$work/$3"
}
extract AGENTS.md '## Install Tower for the user' agent
extract README.md '## Build from source' source
extract README.md '## Legacy Swift app' swift
extract docs/releases/v0.2.0.md '## First install' release

run_block() {
  : > "$LOG"
  rc=0
  (cd "$home" && HOME="$home" TMPDIR="$home/tmp" PATH="$bin" FAULT="$1" \
    /bin/bash "$work/$guide") > "$home/output" 2>&1 || rc=$?
  [ -f "$home/Applications/.tower-first.keep/marker" ] || fail "removed unrelated folder"
  [ -z "$(find "$home/Applications" -name '.tower-first.*' ! -name .tower-first.keep -print)" ] ||
    fail "left staging folder"
  [ -z "$(ls -A "$home/tmp")" ] || fail "left download folder"
}

for guide in agent release source swift; do
  cases="app dangling cli link"
  if [ "$guide" != swift ]; then cases="$cases partial foreign signature check"; fi
  if [ "$guide" = agent ] || [ "$guide" = release ]; then cases="$cases missing corrupt"; fi
  for fault in $cases; do
    home="$work/$guide $fault"
    export LOG="$home/log"
    mkdir -p "$home/Applications/.tower-first.keep" "$home/.local/bin" "$home/tmp" "$home/scripts"
    touch "$home/Applications/.tower-first.keep/marker"
    app="$home/Applications/Tower-rs.app"
    cli="$home/.local/bin/tower-rs"
    if [ "$guide" = swift ]; then
      app="$home/Applications/Tower.app"
      cli="$home/.local/bin/tower"
      cp "$bin/mock" "$home/scripts/install.sh"
    fi
    case "$fault" in
      app) mkdir "$app"; touch "$app/keep" ;;
      dangling) ln -s "$home/absent" "$app" ;;
      cli) ln -s "$home/absent" "$cli" ;;
    esac
    run_block "$fault"
    [ "$rc" != 0 ] || fail "accepted failure"
    case "$fault" in
      app|dangling|cli)
        [ ! -s "$LOG" ] && grep -q 'Quit Tower' "$home/output" || fail "missed existing destination"
        case "$fault" in
          app) [ -f "$app/keep" ] || fail "removed app" ;;
          dangling) [ -L "$app" ] || fail "removed app link" ;;
          cli) [ -L "$cli" ] || fail "removed CLI link" ;;
        esac ;;
      link|check)
        [ -d "$app" ] && grep -Fq "$app" "$home/output" && grep -Fq "$cli" "$home/output" ||
          fail "missing recovery instructions"
        if [ "$fault" = link ]; then
          [ ! -L "$cli" ] || fail "unexpected link"
          if grep -Eq '^(open|tower-rs) ' "$LOG"; then fail "ran after link failure"; fi
        else
          [ -L "$cli" ] && grep -q 'move both aside' "$home/output" || fail "unknown check residue"
        fi ;;
      *)
        [ ! -e "$app" ] && [ ! -L "$cli" ] || fail "left partial install"
        case "$fault" in
          missing|corrupt) if grep -q '^ditto ' "$LOG"; then fail "unpacked without checksum"; fi ;;
          signature) grep -q '^codesign ' "$LOG" || fail "never checked signature" ;;
          partial)
            grep -q '^partial bundle' "$LOG" || fail "never wrote partial fixture"
            run_block retry
            [ "$rc" = 0 ] && [ -x "$cli" ] && [ -d "$app" ] || fail "retry failed"
            grep -q '^codesign ' "$LOG" || fail "unchecked retry"
            case "$guide" in
              agent) grep -q '^tower-rs mcp' "$LOG" || fail "missing MCP check" ;;
              source) grep -q '^tower-rs status' "$LOG" || fail "missing status check" ;;
              release) grep -q '^open ' "$LOG" || fail "missing launch" ;;
            esac
            if [ "$guide" != source ]; then grep -q 'Checksum OK' "$home/output" || fail "no confirmation"; fi ;;
        esac ;;
    esac
  done
  echo "PASS: $guide first install"
done
