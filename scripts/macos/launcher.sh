#!/bin/sh
# WorkDive.app launcher.
#
# With arguments it behaves exactly like the `workdive` CLI, so the bundle can
# be used from a terminal: /Applications/WorkDive.app/Contents/MacOS/WorkDive doctor --json
#
# Opened from Finder it becomes the resident daemon: the one process that owns
# the HUD pill, the menu-bar tray and the local IPC socket. A second launch
# while the daemon is already answering just exits quietly.
set -eu

HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
BIN="$HERE/../Resources/bin/workdive"

if [ ! -x "$BIN" ]; then
    printf 'WorkDive: missing executable %s\n' "$BIN" >&2
    exit 1
fi

if [ "$#" -gt 0 ]; then
    exec "$BIN" "$@"
fi

if "$BIN" daemon status --json >/dev/null 2>&1; then
    exit 0
fi

LOG_DIR="${HOME}/Library/Logs/WorkDive"
mkdir -p "$LOG_DIR"
exec "$BIN" daemon run >>"$LOG_DIR/app.log" 2>&1
