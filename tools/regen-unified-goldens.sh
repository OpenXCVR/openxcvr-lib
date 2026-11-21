#!/usr/bin/env bash
# Regenerate (default) or verify (--check) the unified canonical-JSON goldens
# under tests/golden/unified/ from the Rust core (spec §9 Parity).
#
#   tools/regen-unified-goldens.sh          write the corpus, then verify it
#   tools/regen-unified-goldens.sh --check  read-only: fail on missing, extra
#                                           or stale goldens
#
# --check is read-only even when OPENXCVR_UNIFIED_GOLDENS=write is already
# exported. Any other argument is an error; the script does not guess.
#
# The goldens are generated output and are never edited: to change one, change
# the core or the corpus rule and rerun this script. See
# tests/golden/unified/README.md.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

usage() {
    echo "usage: $0 [--check]" >&2
    exit 2
}

if [[ $# -gt 1 || ( $# -eq 1 && "$1" != "--check" ) ]]; then
    usage
fi

if [[ "${1:-}" == "--check" ]]; then
    # Drop an inherited writer variable so cargo cannot prune or rewrite.
    unset OPENXCVR_UNIFIED_GOLDENS
    exec cargo test -p openxcvr --test unified_goldens
fi

exec env OPENXCVR_UNIFIED_GOLDENS=write cargo test -p openxcvr --test unified_goldens
