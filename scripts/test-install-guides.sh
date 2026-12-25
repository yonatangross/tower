#!/bin/bash
# Run the published first-install blocks verbatim, including error handling.
# Only fixture commands and a short list of system utilities are on PATH.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/tower-guides.XXXXXX")"
trap 'rm -rf "$work"' EXIT
bin="$work/bin"
mkdir "$bin"
for tool in /bin/{mkdir,rm} /usr/bin/{grep,mktemp,plutil,shasum}; do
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
    case "$FAULT" in
      missing) exit 0 ;;
      other|extra)
        echo another > other.zip
        set -- other.zip
        if [ "$FAULT" = extra ]; then set -- Tower-rs.app.zip other.zip; fi ;;
      *) set -- Tower-rs.app.zip ;;
    esac
    shasum -a 256 "$@" > Tower-rs.app.zip.sha256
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
    case "$FAULT" in
      HUP|INT|TERM) kill -s "$FAULT" "$PPID"; exit 0 ;;
    esac
    id=ai.yonyon.tower.rs
    if [ "$FAULT" = foreign ]; then id=example.other; fi
    plutil -create xml1 "$bundle/Contents/Info.plist"
    plutil -insert CFBundleIdentifier -string "$id" "$bundle/Contents/Info.plist"
    exe="$bundle/Contents/MacOS/tower-rs"
    case "$FAULT" in
      absent) exit 0 ;;
      directory) mkdir "$exe" ;;
      nonexec) echo fixture > "$exe" ;;
      exe_link) /bin/ln -s "$0" "$exe" ;;
      bundle_link)
        /bin/cp "$0" "$exe"
        /bin/mv "$bundle" "$bundle.real"
        /bin/ln -s "$bundle.real" "$bundle" ;;
      *) /bin/cp "$0" "$exe" ;;
    esac ;;
  codesign)
    [ "$*" = "--verify --deep --strict ${!#}" ] || exit 13
    [ "${!#}" != "$HOME/Applications/Tower-rs.app" ] || exit 14
    [ "$FAULT" != signature ] || exit 15
    if [ "$FAULT" = changed ]; then echo keep > "$HOME/.local/bin/tower-rs"; fi ;;
  mv)
    if [ "$FAULT" = race ]; then
      mkdir "$HOME/Applications/Tower-rs.app"
      echo keep > "$HOME/Applications/Tower-rs.app/marker"
    fi
    /bin/mv "$@" ;;
  ln) [ "$FAULT" != link ] || exit 16; /bin/ln "$@" ;;
  tower-rs|open)
    [ "$FAULT" != check ] || exit 17
    if [ "$1" = mcp ]; then read -r request; echo tower_status; fi ;;
  install.sh)
    [ "$*" = "--from-release v0.1.4" ] || exit 18
    [ "$FAULT" != installer ] || exit 20
    mkdir -p "$HOME/Applications/Tower.app/Contents/MacOS"
    /bin/cp "$0" "$HOME/Applications/Tower.app/Contents/MacOS/Tower" ;;
  *) exit 19 ;;
esac
MOCK
chmod +x "$bin/mock"
for tool in gh git ditto codesign mv ln open; do cp "$bin/mock" "$bin/$tool"; done

fail() {
  cat "$LOG" "$home/output" >&2
  echo "FAIL: $shell $guide $fault: $*" >&2
  exit 1
}

extract() {
  awk -v heading="$2" '$0 == heading { found=1 } found && /^```bash$/ { body=1; next }
    body && /^```$/ { exit } body { print }' "$repo/$1" > "$work/$3"
  [ -s "$work/$3" ] || { echo "Missing guide block in $1" >&2; exit 1; }
  /bin/bash -n "$work/$3"
  /bin/zsh -fn "$work/$3"
}
extract AGENTS.md '## Install Tower for the user' agent
extract README.md '## Build from source' source
extract README.md '## Legacy Swift app' swift
extract docs/releases/v0.2.0.md '## First install' release

run_block() {
  : > "$LOG"
  rc=0
  (cd "$home" && HOME="$home" TMPDIR="$home/tmp" PATH="$bin" FAULT="$1" \
    "${runner[@]}" "$work/$guide") > "$home/output" 2>&1 || rc=$?
  [ -f "$home/Applications/.tower-first.keep/marker" ] || fail "removed unrelated folder"
  [ -z "$(find "$home/Applications" -name '.tower-first.*' ! -name .tower-first.keep -print)" ] ||
    fail "left staging folder"
  [ -z "$(ls -A "$home/tmp")" ] || fail "left download folder"
}

# The Swift playbooks must refer to the one guarded first install.
for doc in docs/playbooks/setup.md docs/reference.md docs/playbooks/troubleshooting.md; do
  if ! grep -q 'README.md#legacy-swift-app' "$repo/$doc" ||
      grep -Eq '(^|[[:space:]])(ln -|ditto |unzip |shasum |gh release download|scripts/install.sh --)' "$repo/$doc"; then
    echo "FAIL: $doc must point to the Legacy Swift app block" >&2
    exit 1
  fi
done

test_guide() {
  local guide="$1" cases="app dangling cli link"
  if [ "$guide" = swift ]; then
    cases="$cases installer success"
  else
    cases="$cases partial foreign signature check changed race absent directory nonexec exe_link bundle_link HUP INT TERM"
    if [ "$guide" != source ]; then cases="$cases missing corrupt other extra"; fi
  fi
  for fault in $cases; do
    home="$work/${shell##*/} $guide $fault"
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
    if [ "$fault" = success ]; then
      [ "$rc" = 0 ] && [ -L "$cli" ] && [ -x "$cli" ] || fail "Swift first install failed"
      continue
    fi
    [ "$rc" != 0 ] || fail "accepted failure"
    case "$fault" in
      app|dangling|cli)
        [ ! -s "$LOG" ] && grep -q 'Quit Tower' "$home/output" || fail "missed existing destination"
        case "$fault" in
          app) [ -f "$app/keep" ] || fail "removed app" ;;
          dangling) [ -L "$app" ] || fail "removed app link" ;;
          cli) [ -L "$cli" ] || fail "removed CLI link" ;;
        esac ;;
      changed)
        [ ! -e "$app" ] && [ "$(cat "$cli")" = keep ] && grep -q 'Quit Tower' "$home/output" ||
          fail "missed changed CLI"
        if grep -q '^mv ' "$LOG"; then fail "moved after destination changed"; fi ;;
      race)
        [ "$(cat "$app/marker")" = keep ] && grep -q 'destination changed' "$home/output" ||
          fail "missed skipped move"
        if grep -q '^ln ' "$LOG"; then fail "linked another app"; fi ;;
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
          installer)
            grep -q '^install.sh --from-release v0.1.4' "$LOG" || fail "never ran Swift installer"
            if grep -q '^ln ' "$LOG"; then fail "linked after installer failed"; fi ;;
          HUP|INT|TERM)
            [ "$rc" = 1 ] && grep -q 'Install interrupted' "$home/output" ||
              fail "signal trap did not report interruption (exit $rc)"
            if grep -q '^codesign ' "$LOG"; then fail "continued after signal"; fi ;;
          absent|directory|nonexec|exe_link|bundle_link|foreign)
            grep -q 'staged app is incomplete' "$home/output" || fail "missed invalid app"
            if grep -q '^codesign ' "$LOG"; then fail "verified invalid app"; fi ;;
          missing|corrupt|other|extra) if grep -q '^ditto ' "$LOG"; then fail "unpacked without checksum"; fi ;;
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
  echo "PASS: $shell $guide first install"
}

for shell in /bin/bash /bin/zsh; do
  runner=("$shell")
  if [ "$shell" = /bin/zsh ]; then runner+=(-f); fi
  for guide in agent release source swift; do
    test_guide "$guide"
  done
done
