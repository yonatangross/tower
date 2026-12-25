#!/usr/bin/env bash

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
