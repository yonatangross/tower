#!/usr/bin/env bash

# Process matching uses one literal directory. Resolving an alias silently
# could miss an app launched using the other spelling, including on rollback.
tower_check_install_dir() {
  local ancestor="$1" suffix="" physical
  if [[ "$ancestor" != /* ]]; then ancestor="$(pwd -P)/$ancestor"; fi
  while [ ! -e "$ancestor" ] && [ ! -L "$ancestor" ]; do
    suffix="/${ancestor##*/}$suffix"
    ancestor="${ancestor%/*}"
    if [ -z "$ancestor" ]; then ancestor=/; fi
  done
  if ! physical="$(cd -P -- "$ancestor" 2>/dev/null && pwd -P)"; then
    echo "Tower cannot resolve $1 at $ancestor, so choose an accessible physical folder." >&2
    return 1
  fi
  if [ -n "$suffix" ]; then physical="${physical%/}$suffix"; fi
  if [[ "$1" != "$physical" || "$1/" == *//* || "$1/" == */./* || "$1/" == */../* ]]; then
    echo "For $1 (physical path $physical), use an absolute path without links or a trailing slash." >&2
    return 1
  fi
}

# A legacy copy outside this install can use the same data. Only report
# the executable path, never its arguments, and never signal that copy.
tower_check_other_legacy_apps() {
  local matches rc=0 pid command bundle suffix=/Contents/MacOS/HQClaudeLimits
  matches="$(pgrep -U "$(id -u)" -fl "^/.*$suffix( |\$)")" || rc=$?
  if [ "$rc" = 1 ]; then return 0; fi
  if [ "$rc" != 0 ]; then
    echo "Could not check for running legacy apps. Try again." >&2
    return 1
  fi
  while read -r pid command; do
    if [[ "$command" != /*"$suffix"* ]]; then
      echo "Could not identify a running legacy app. Quit it first, then try again." >&2
      return 1
    fi
    bundle="${command%%"$suffix"*}"
    if [[ "${bundle%/*}" != "$1" || "$bundle" != *.app ]]; then
      echo "$bundle$suffix is running. Quit it first, then try again." >&2
      return 1
    fi
  done <<< "$matches"
}

# A power loss can leave the previous copy between renames. Check even
# before update.sh's fast path, which can open the app without install.sh.
tower_check_interrupted_install() {
  local backup
  for backup in "$1"/.tower-install.*/previous.app; do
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
