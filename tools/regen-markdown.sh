#!/usr/bin/env bash
# Regenerate the Markdown reference from the canonical codegen IR/resolver.
# Usage: tools/regen-markdown.sh [--schemas PATH] [--out PATH] [spec...]
# With no spec names, every direct child of the schemas root that has
# _index.yaml is rendered in topological import order, plus unified when
# schemas/unified/vocabulary.yaml is present.
# --print-default-specs prints the binding default spec set on one line and
# exits. That set is what wrappers such as gen-docs.py select; it is not the
# no-argument reference set above.
set -euo pipefail
DEFAULT_SPECS=(cmis sff-8636 sff-8472)
if [[ "${1:-}" == "--print-default-specs" ]]; then
    echo "${DEFAULT_SPECS[*]}"
    exit 0
fi
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SCHEMAS="$REPO_ROOT/schemas"
OUT="$REPO_ROOT/docs/reference"
SPECS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --schemas|--out)
            if [[ $# -lt 2 ]]; then
                echo "Missing path for $1" >&2
                exit 1
            fi
            if [[ "$1" == --schemas ]]; then SCHEMAS="$2"; else OUT="$2"; fi
            shift 2
            ;;
        *,*)
            echo "Pass specs as separate arguments to $0, not as a comma-separated list: $1" >&2
            exit 2
            ;;
        *) SPECS+=("$1"); shift ;;
    esac
done
# Resolve caller-supplied relative paths before changing to the repository.
SCHEMAS="$(realpath "$SCHEMAS")"
OUT="$(realpath -m "$OUT")"

cd "$REPO_ROOT"
CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi

if [[ ${#SPECS[@]} -eq 0 ]]; then
    "${CODEGEN[@]}" generate --schemas "$SCHEMAS" --out "$OUT" --all --lang markdown
else
    printf -v spec_set '%s,' "${SPECS[@]}"
    "${CODEGEN[@]}" generate --schemas "$SCHEMAS" --out "$OUT" --spec-set "${spec_set%,}" --lang markdown
fi
