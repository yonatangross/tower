#!/bin/bash
# Renders the Rust panel to a PNG from the INVENTED demo store, never a real
# account. It is the page the app hosts (rust/crates/tower-ui/assets/panel.html)
# fed the exact feed the app builds (the panel_feed example), drawn by a
# headless browser instead of the app's WKWebView. So it matches the app's
# content and layout; the menu bar and the window frame are not part of it.
#
#   rust/scripts/panel-shot.sh [out.png] [active-seat]
#
# Defaults: docs/images/panel-rust.png, active seat "work".
# Needs python3, cargo and one browser driver:
#   PANEL_SHOT_BROWSER=agent-browser   (default when agent-browser is on PATH)
#   PANEL_SHOT_BROWSER=chrome          (CHROME=/path/to/Chrome to override)
# PANEL_SHOT_SCALE sets the device pixel ratio (default 2).
# PANEL_SHOT_HTML=/abs/path.html also keeps the composed page (the panel with the
# demo feed applied); PANEL_SHOT_BROWSER=none then stops after writing it.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:-$ROOT/docs/images/panel-rust.png}"
ACTIVE="${2:-work}"
SCALE="${PANEL_SHOT_SCALE:-2}"
if [ -n "${PANEL_SHOT_BROWSER:-}" ]; then
  BROWSER="$PANEL_SHOT_BROWSER"
elif command -v agent-browser >/dev/null 2>&1; then
  BROWSER="agent-browser"
else
  BROWSER="chrome"
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/tower-panel-shot.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

python3 "$ROOT/scripts/demo-store.py" "$WORK/store" --pi --active "$ACTIVE" >/dev/null

(cd "$ROOT/rust" && TOWER_DEMO=1 TOWER_SUPPORT_DIR="$WORK/store" \
  cargo run -q -p tower-ui --example panel_feed) > "$WORK/feed.json"

# Same page, plus the one call the app makes with evaluateJavaScript. The
# feed goes through a file, never a shell argument.
python3 - "$ROOT/rust/crates/tower-ui/assets/panel.html" "$WORK/feed.json" "$WORK/panel.html" <<'PY'
import sys
page = open(sys.argv[1]).read()
feed = open(sys.argv[2]).read().strip()
assert page.count("</body>") == 1
call = "<script>window.towerUpdate(%s);</script>\n</body>" % feed
open(sys.argv[3], "w").write(page.replace("</body>", call))
PY

if [ -n "${PANEL_SHOT_HTML:-}" ]; then
  cp "$WORK/panel.html" "$PANEL_SHOT_HTML"
  echo "wrote $PANEL_SHOT_HTML (composed page, invented demo store)"
fi
mkdir -p "$(dirname "$OUT")"
case "$BROWSER" in
  none)
    exit 0
    ;;
  agent-browser)
    # The body element is the panel: its box is the PNG, so no height probe.
    agent-browser set viewport 452 1400 "$SCALE" >/dev/null
    agent-browser open "file://$WORK/panel.html" >/dev/null
    agent-browser wait 500 >/dev/null
    agent-browser screenshot body "$OUT" >/dev/null
    agent-browser close >/dev/null 2>&1 || true
    ;;
  chrome)
    CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
    [ -x "$CHROME" ] || { echo "panel-shot: Chrome not found at $CHROME (set CHROME=)" >&2; exit 1; }
    flags=(--headless=new --disable-gpu --no-first-run --no-default-browser-check
           --hide-scrollbars --user-data-dir="$WORK/profile"
           --force-device-scale-factor="$SCALE")
    # Pass 1 measures the page, pass 2 shoots a window of exactly that height.
    python3 - "$WORK/panel.html" "$WORK/height.html" <<'PY'
import sys
page = open(sys.argv[1]).read()
probe = ('<script>setTimeout(function(){document.title="H"+Math.ceil('
         'document.body.getBoundingClientRect().height)},300);</script>\n</body>')
open(sys.argv[2], "w").write(page.replace("</body>", probe))
PY
    H="$("$CHROME" "${flags[@]}" --window-size=452,2000 --virtual-time-budget=3000 \
          --dump-dom "file://$WORK/height.html" 2>/dev/null \
          | sed -n 's/.*<title>H\([0-9][0-9]*\)<\/title>.*/\1/p' | head -1 || true)"
    [ -n "$H" ] || { echo "panel-shot: could not measure the page height" >&2; exit 1; }
    "$CHROME" "${flags[@]}" --window-size="452,$((H + 8))" --virtual-time-budget=3000 \
      --screenshot="$OUT" "file://$WORK/panel.html" >/dev/null 2>&1 || true
    ;;
  *)
    echo "panel-shot: unknown PANEL_SHOT_BROWSER '$BROWSER' (agent-browser or chrome)" >&2
    exit 2
    ;;
esac

[ -s "$OUT" ] || { echo "panel-shot: $BROWSER wrote no screenshot" >&2; exit 1; }
echo "wrote $OUT (browser: $BROWSER, ${SCALE}x, active seat: $ACTIVE, invented demo store)"
