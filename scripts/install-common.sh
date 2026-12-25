#!/usr/bin/env bash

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
      echo "An interrupted install left a backup at $backup. Check it before trying again." >&2
      return 1
    fi
  done
}

# pgrep and pkill take extended regular expressions. A user's directory
# name is literal, including any periods, brackets or parentheses.
tower_process_root() {
  printf '%s\n' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g'
}
