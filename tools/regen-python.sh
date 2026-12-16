#!/usr/bin/env bash
# Regenerate Python bindings for one or all specs.
# Usage: tools/regen-python.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified (omit for the binding trio)
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

OUT="$REPO_ROOT/bindings/python/openxcvr/_generated"

SPECS=("${@}")
if [[ ${#SPECS[@]} -eq 0 ]]; then
    SPECS=(cmis sff-8636 sff-8472)
fi

cd "$REPO_ROOT"
CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi
for spec in "${SPECS[@]}"; do
    case "$spec" in
        cmis|sff-8636|sff-8472|cmis-lt-1.0|unified)
            echo "→ $spec → $OUT"
            "${CODEGEN[@]}" generate \
                --spec "$spec" \
                --lang python \
                --out "$OUT"
            ;;
        *) echo "Unknown spec: $spec" >&2; exit 1 ;;
    esac
done
echo "Done."
