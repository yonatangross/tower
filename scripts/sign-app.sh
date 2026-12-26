#!/usr/bin/env bash
# strict-mode: opt-out sourced library; callers set -euo pipefail
# TOWER_SIGNED is this library's result, read by the sourcing script.
# shellcheck disable=SC2034
# Sourced by both builders and the Swift installer (#121).
#
# Prefer a self-signed identity named "Tower Dev" when available. Keeping the
# designated requirement stable helps Keychain access across builds (#68), but
# macOS can still ask again when the binary changes. CI uses ad hoc signatures.
#
# #121: build-app.sh already signed with Tower Dev, but install.sh --from-artifact and
# update.sh copied the ad-hoc CI bundle into ~/Applications as it came, so every update
# changed the designated requirement and orphaned the owned seat items. install.sh now
# re-signs a downloaded bundle through this same function.
#
# Pass the selected identity to codesign by hash to avoid ambiguous names.
#
# Run tower_sign_preflight <installed-app> [output-app] before doing any work.
# tower_sign_app <app-path> [adhoc-fallback: yes|no]
#   Sets TOWER_SIGNED to "Tower Dev", "ad-hoc" or "" (left as it was).
#   With the fallback "no", a machine without the identity leaves the bundle's existing
#   signature untouched (install.sh: the artifact is already ad-hoc signed).

TOWER_SIGN_IDENTITY_NAME="Tower Dev"

# Builders remove old output and discard failed bundles. Compare directory
# identities so a symlink or a different spelling cannot target a live install.
tower_check_build_output() {
  if [[ "$1" -ef "$HOME/Applications" || "$1" -ef /Applications ]]; then
    echo "Cannot build directly in Applications. Use the default dist folder, then install the finished app." >&2
    return 1
  fi
}

# Inspect the leaf authority only. A display failure is not proof of ad hoc
# signing, even if codesign printed partial information before it failed.
tower_app_signer() {
  local info
  if ! info="$(LC_ALL=C codesign -dv --verbose=4 "$1" 2>&1)"; then
    case "$info" in
      *"code object is not signed at all"*) echo unsigned; return 0 ;;
    esac
    return 1
  fi
  case "$(awk '/^Authority=|^Signature=adhoc$/ { print; exit }' <<< "$info")" in
    Signature=adhoc) echo adhoc ;;
    "Authority=$TOWER_SIGN_IDENTITY_NAME") echo tower-dev ;;
    *) echo unknown ;;
  esac
}

tower_check_signatures() {
  local app signer
  TOWER_SIGN_REQUIRED=0
  for app in "$@"; do
    [ -d "$app" ] || continue
    if ! signer="$(tower_app_signer "$app")"; then
      if [ ! -f "$app/Contents/Info.plist" ]; then
        echo "Missing Info.plist in $app. If this is an unfinished build, delete this folder and run again." >&2
      else
        echo "Cannot check the signature of $app. Nothing was changed." >&2
      fi
      return 1
    fi
    # Builders may replace unsigned output. Launching it is never allowed.
    case "$signer" in
      adhoc|unsigned) continue ;;
      tower-dev) TOWER_SIGN_REQUIRED=1 ;;
      *)
        echo "Cannot confirm the Tower Dev signer of $app. Nothing was changed." >&2
        echo "If you signed it with another identity, move the app aside and run again." >&2
        return 1 ;;
    esac
  done
}

tower_sign_preflight() {
  local identities
  tower_check_signatures "$@" || return 1

  # A restricted session can see the installed signature but no identities.
  # Keep the selected hash for signing so a later lookup cannot change policy.
  if ! identities="$(security find-identity -v -p codesigning 2>/dev/null)"; then
    echo "Could not look up signing identities." >&2
    identities=""
  fi
  TOWER_SIGN_HASH="$(printf '%s\n' "$identities" |
    awk -v want="\"$TOWER_SIGN_IDENTITY_NAME\"" 'index($0, want) { print $2; exit }')"
  if [ "$TOWER_SIGN_REQUIRED" = 1 ] && [ -z "$TOWER_SIGN_HASH" ]; then
    echo "This session cannot reach the signing key Tower Dev. Run this from a normal Terminal window. Nothing was built or changed." >&2
    return 1
  fi
}

tower_sign_app() {
  local app="$1" adhoc_fallback="${2:-yes}" sign_hash="$TOWER_SIGN_HASH"
  TOWER_SIGNED=""
  if [ -n "$sign_hash" ]; then
    echo "Signing the app with Tower Dev."
    # codesign can repeat the certificate fingerprint on failure.
    if codesign --force --timestamp=none --sign "$sign_hash" "$app" >/dev/null 2>&1; then
      TOWER_SIGNED="$TOWER_SIGN_IDENTITY_NAME"
      return 0
    fi
    echo "Tower Dev signing failed. Refusing to use an ad hoc signature." >&2
    return 1
  fi
  if [ "$adhoc_fallback" != "yes" ]; then
    echo "==> keeping the bundle's own signature"
    return 0
  fi
  echo "==> ad-hoc codesign"
  codesign --force --sign - "$app" || return 1
  TOWER_SIGNED="ad-hoc"
}

# Only builders own their newly assembled output. Never remove an installed
# app or a caller's input bundle on a signing failure.
tower_sign_build() {
  if ! tower_sign_app "$1" yes; then
    rm -rf "$1"
    return 1
  fi
}
