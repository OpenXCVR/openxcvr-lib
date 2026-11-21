#!/usr/bin/env bash
# Wrapper to execute the Regeneration Equality gate.
#
# The gate regenerates every generator output in this repository: the nine
# binding language surfaces and the Markdown reference (tools/regen-all.sh)
# and the unified canonical-JSON goldens (tools/regen-unified-goldens.sh), so
# a stale golden fails the same drift check as a stale binding.
#
# The regeneration command is relative to the repository root.
# check-regen-equality.py runs it with that root as the working directory, so
# this shell command must not interpolate the checkout path: a path with a
# blank would split. Later arguments are forwarded and may override
# --regen-cmd. Both a clean tree and --allow-dirty use this same command.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 "$REPO_ROOT/tools/check-regen-equality.py" \
    --regen-cmd "bash -c 'tools/regen-all.sh && tools/regen-unified-goldens.sh'" \
    "$@"
