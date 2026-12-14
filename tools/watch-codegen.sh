#!/usr/bin/env bash
# Wave 2b — live codegen watch.
#
# Watches schemas/ and, on any change, regenerates every binding and prints a
# color diff of the generated trees so a schema edit's downstream impact is
# visible immediately.
#
# Requires: inotify-tools (`inotifywait`). Falls back to a one-shot regen+diff
# with a notice if inotifywait is absent.
#
# Usage: tools/watch-codegen.sh
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

regen_all() {
    echo "→ regenerating all bindings…"
    local status
    if tools/regen-all.sh; then
        echo "→ generated-tree diff:"
    else
        status=$?
        echo "Binding regeneration failed (exit $status)." >&2
        return "$status"
    fi
    git --no-pager diff --color=always -- bindings/ ':(glob)crates/*/src/generated/**'
    echo "→ done ($(date +%T)). Watching…"
}

regen_all

if ! command -v inotifywait >/dev/null 2>&1; then
    echo "NOTE: inotifywait not found (install inotify-tools) — ran one-shot regen only." >&2
    exit 0
fi

while :; do
    inotifywait -r -q -e modify,create,delete,move schemas/ >/dev/null
    sleep 0.3   # debounce burst writes
    regen_all
done
