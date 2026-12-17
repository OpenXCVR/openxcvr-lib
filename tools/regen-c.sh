#!/usr/bin/env bash
# Regenerate C bindings for one or all specs.
# Usage: tools/regen-c.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified (omit for all C surfaces)
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi

DO_UNIFIED=0
if [[ $# -eq 0 ]]; then
    "${CODEGEN[@]}" generate --all --lang c
    DO_UNIFIED=1
else
    for spec in "$@"; do
        case "$spec" in
            cmis|sff-8636|sff-8472|cmis-lt-1.0) ;;
            unified) DO_UNIFIED=1 ;;
            *) echo "Unknown spec: $spec; expected cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified" >&2; exit 1 ;;
        esac
    done
    printf -v spec_set '%s,' "$@"
    "${CODEGEN[@]}" generate --spec-set "${spec_set%,}" --lang c
fi

if [[ "$DO_UNIFIED" -eq 1 && -f "$REPO_ROOT/bindings/c/unified-ffi/src/generated.rs" ]]; then
    rustfmt --edition 2021 bindings/c/unified-ffi/src/generated.rs
fi
echo "Done."
