#!/usr/bin/env bash
# Local UI development only: uses the packaging script's explicit stub engine.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MODE="${1:-run}"
case "$MODE" in
    run|--verify|--logs|--telemetry) ;;
    *) echo "usage: $0 [--verify|--logs|--telemetry]" >&2; exit 64 ;;
esac
export CLANG_MODULE_CACHE_PATH="$ROOT_DIR/apps/macos/.build/ModuleCache"
cd "$ROOT_DIR/apps/macos"
CONFIG=debug scripts/package-app.sh --allow-stub
# Only stop this checkout's app, rather than another RF Code installation.
APP="$ROOT_DIR/apps/macos/build/RF Code.app"
pkill -f "^$APP/Contents/MacOS/RFCode( |$)" >/dev/null 2>&1 || true
/usr/bin/open -n "$APP"
case "$MODE" in
    --verify)
        sleep 2
        pgrep -f "^$APP/Contents/MacOS/RFCode( |$)" >/dev/null
        echo "RF Code launched: $APP"
        ;;
    --logs)
        /usr/bin/log stream --info --style compact --predicate 'process == "RFCode"'
        ;;
    --telemetry)
        /usr/bin/log stream --info --style compact --predicate 'subsystem == "roadfinancial.co.kr.rfcode"'
        ;;
esac
