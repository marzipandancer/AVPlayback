#!/bin/bash
# test-deck.sh : run test copies of AVPlayback beside the installed app.
#
#   tools/test-deck.sh build                 build the UI and a debug app with the UI embedded
#   tools/test-deck.sh start [name] [port]   one deck (default: TestMain on 3200)
#   tools/test-deck.sh two                   a main on 3200 and a backup on 3300
#   tools/test-deck.sh stop                  stop the test decks (and only them)
#
# Test decks keep their own state under src-tauri/target/test-decks, so the
# real playlist is never touched, and their output opens in a small window
# instead of fullscreen. Drive them with tools/avp.mjs, or open
# http://127.0.0.1:3200/control in a browser.
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIR="$ROOT/src-tauri/target/test-decks"
BIN="$DIR/avp-test"
PNPM="npx -y pnpm@10.21.0"
TEST_WINDOW='{"tauri":{"windows":[{"label":"control","title":"AVPlayback TEST — Control","width":1100,"height":820,"x":40,"y":60,"minWidth":900,"minHeight":600,"maximized":false,"resizable":true,"fileDropEnabled":true,"additionalBrowserArgs":"--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required"}]}}'

start() { # name port rect
  mkdir -p "$DIR/$1"
  ( PLAYBACK_NAME="$1" PLAYBACK_PORT="$2" PLAYBACK_STATE="$DIR/$1/state.json" \
    PLAYBACK_OUTPUT_RECT="${3:-1300,60,640,360}" nohup "$BIN" > "$DIR/$1/stdout.log" 2>&1 & )
  echo "started $1 on http://127.0.0.1:$2/control"
}

case "${1:-}" in
  build)
    # The app embeds the Stream Deck plugin package: repack it only when the
    # plugin's files are newer, so a plain build leaves the tree clean.
    PKG="$ROOT/streamdeck/com.avplayback.streamdeck.streamDeckPlugin"
    if [ -n "$(find "$ROOT/streamdeck/com.avplayback.streamdeck.sdPlugin" -type f -newer "$PKG" 2>/dev/null | head -1)" ] || [ ! -f "$PKG" ]; then
      (cd "$ROOT/streamdeck" && ./build.sh)
    fi
    (cd "$ROOT/desktop-ui" && $PNPM build)
    # The name "app" is shared with other projects' debug builds, so the test
    # copy gets its own name and is stopped by that path only.
    # The window is titled "AVPlayback TEST" so it can't be mistaken for the
    # real one. (A window list in TAURI_CONFIG replaces the whole list, so the
    # control window is spelled out in full.)
    (cd "$ROOT/src-tauri" && touch src/main.rs && TAURI_CONFIG="$TEST_WINDOW" cargo build --features custom-protocol)
    mkdir -p "$DIR"
    pkill -f "$BIN" 2>/dev/null || true
    sleep 0.5
    cp "$ROOT/src-tauri/target/debug/app" "$BIN"
    echo "test copy ready: $BIN"
    ;;
  start) start "${2:-TestMain}" "${3:-3200}" ;;
  two)
    start TestMain 3200 "1300,60,640,360"
    sleep 2
    start TestBackup 3300 "1300,500,640,360"
    ;;
  stop) pkill -f "$BIN" 2>/dev/null && echo "stopped" || echo "no test deck was running" ;;
  *) sed -n '2,13p' "$0"; exit 1 ;;
esac
