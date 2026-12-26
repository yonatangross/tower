#!/usr/bin/env bash

# shellcheck source=scripts/sign-app.sh
. "$(dirname "${BASH_SOURCE[0]}")/sign-app.sh"

# The pre-v0.1 app kept this identifier and executable across three names.
# Both ad hoc and Tower Dev builds must pass the same integrity check.
tower_verify_swift_app() {
  local app="$1" program="$2" identifier part signer
  local plist="$1/Contents/Info.plist" exe="$1/Contents/MacOS/$2"
  case "$program" in
    Tower) identifier=ai.yonyon.tower ;;
    HQClaudeLimits) identifier=ai.yonatan-hq.claude-limits ;;
    *) return 1 ;;
  esac
  for part in "$app" "$app/Contents" "$app/Contents/MacOS" "$plist" "$exe"; do
    if [ -L "$part" ]; then
      echo "Cannot verify $app because $part is a symbolic link." >&2
      return 1
    fi
  done
  if [ ! -d "$app" ] || [ ! -f "$plist" ]; then
    echo "Missing app bundle or Info.plist at $app." >&2
    return 1
  fi
  if [ "$(plutil -extract CFBundleIdentifier raw "$plist" 2>/dev/null)" != "$identifier" ]; then
    echo "Unexpected or unreadable bundle identifier in $app. This may be a different app." >&2
    return 1
  fi
  if [ "$(plutil -extract CFBundleExecutable raw "$plist" 2>/dev/null)" != "$program" ] ||
     [ ! -f "$exe" ] || [ ! -x "$exe" ]; then
    echo "Missing or invalid $program executable in $app." >&2
    return 1
  fi
  if ! codesign --verify --deep --strict "$app" >/dev/null 2>&1; then
    echo "Could not verify the signature of $app." >&2
    return 1
  fi
  # Strict verification checks integrity. The name is not proof of origin.
  if ! signer="$(tower_app_signer "$app")"; then
    echo "Could not read the signer of $app." >&2
    return 1
  fi
  case "$signer" in
    adhoc|tower-dev) return 0 ;;
    *) echo "Unconfirmed signer for $app. Expected Tower Dev or an ad hoc signature." >&2; return 1 ;;
  esac
}

# Process matching uses one literal directory. Resolving an alias silently
# could miss an app launched using the other spelling, including on rollback.
tower_check_install_dir() {
  local ancestor="$1" suffix="" physical
  if [[ "$ancestor" != /* ]]; then ancestor="$(/bin/pwd -P)/$ancestor"; fi
  while [ ! -e "$ancestor" ] && [ ! -L "$ancestor" ]; do
    suffix="/${ancestor##*/}$suffix"
    ancestor="${ancestor%/*}"
    if [ -z "$ancestor" ]; then ancestor=/; fi
  done
  # Bash's builtin pwd can keep the typed case on a case-insensitive disk.
  if ! physical="$(cd -P -- "$ancestor" 2>/dev/null && /bin/pwd -P)"; then
    echo "Tower cannot resolve $1 at $ancestor, so choose an accessible physical folder." >&2
    return 1
  fi
  if [ -n "$suffix" ]; then physical="${physical%/}$suffix"; fi
  if [ -L "$1" ]; then
    printf '%s is a link to %s. Tower needs a real folder there. Move the link aside, run mkdir %q, then try again.\n' \
      "$1" "$physical" "$1" >&2
    return 1
  fi
  if [[ "$1" != "$physical" || "$1/" == *//* || "$1/" == */./* || "$1/" == */../* ]]; then
    echo "For $1 (physical path $physical), use an absolute path without links or a trailing slash." >&2
    return 1
  fi
}

# A legacy copy outside this install can use the same data. Only report
# the executable path, never its arguments, and never signal that copy.
tower_check_other_legacy_apps() {
  local programs program bundle suffix=/Contents/MacOS/HQClaudeLimits
  if ! programs="$(ps -xww -U "$(id -u)" -o comm= 2>/dev/null)"; then
    echo "Could not check for running legacy apps. Try again." >&2
    return 1
  fi
  while IFS= read -r program; do
    [[ "$program" == /*.app"$suffix" ]] || continue
    bundle="${program%"$suffix"}"
    if [ "${bundle%/*}" != "$1" ]; then
      echo "$program is running. Quit it first, then try again." >&2
      return 1
    fi
  done <<< "$programs"
}

# A failed glob looks like an empty folder, even when cd succeeds.
tower_require_listing() {
  if [ ! -x "$1" ] || ! /bin/ls -A "$1" >/dev/null 2>&1; then
    echo "Cannot list $1 to check for backups, so restore folder access and try again." >&2
    return 1
  fi
}

# A power loss can leave the previous copy between renames. Check even
# before update.sh's fast path, which can open the app without install.sh.
tower_check_interrupted_install() {
  local stage backup
  [ -d "$1" ] || return 0
  tower_require_listing "$1" || return 1
  for stage in "$1"/.tower-install.*; do
    [ -d "$stage" ] || continue
    tower_require_listing "$stage" || return 1
    backup="$stage/previous.app"
    if [ -e "$backup" ] || [ -L "$backup" ]; then
      echo "An interrupted install left a backup. Move $backup to another folder before trying again." >&2
      return 1
    fi
  done
}

# pgrep and pkill take extended regular expressions. A user's directory
# name is literal, including any periods, brackets or parentheses.
tower_process_root() {
  printf '%s\n' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g'
}
