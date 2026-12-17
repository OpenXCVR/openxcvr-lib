#!/usr/bin/env bash
# Regenerate Go bindings for one or all specs.
# Usage: tools/regen-go.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified (omit for all Go surfaces)
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi

DO_FAMILIES=0
if [[ $# -eq 0 ]]; then
    "${CODEGEN[@]}" generate --all --lang go
    DO_FAMILIES=1
else
    for spec in "$@"; do
        case "$spec" in
            cmis|sff-8636|sff-8472|cmis-lt-1.0) DO_FAMILIES=1 ;;
            unified) ;;
            *) echo "Unknown spec: $spec; expected cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified" >&2; exit 1 ;;
        esac
    done
    printf -v spec_set '%s,' "$@"
    "${CODEGEN[@]}" generate --spec-set "${spec_set%,}" --lang go
fi

if [[ "$DO_FAMILIES" -eq 1 ]] && command -v gofmt >/dev/null 2>&1; then
    gofmt -w bindings/go/generated
fi
echo "Done."
