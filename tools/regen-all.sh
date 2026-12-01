#!/usr/bin/env bash
# Regenerate all nine binding language surfaces and the Markdown reference.
# Usage: tools/regen-all.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified
# With no arguments: the binding trio, every Markdown namespace, and unified.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

if [[ $# -eq 0 ]]; then
    SELECTION=(--all)
    SPECS=(cmis sff-8636 sff-8472 unified)
else
    for spec in "$@"; do
        if [[ "$spec" == *,* ]]; then
            echo "Pass specs as separate arguments to $0, not as a comma-separated list: $spec" >&2
            exit 2
        fi
    done
    printf -v spec_set '%s,' "$@"
    SELECTION=(--spec-set "${spec_set%,}")
    SPECS=("$@")
fi

cargo run -q -p openxcvr-codegen -- generate "${SELECTION[@]}"

# Only format or refresh secondary outputs for surfaces we just regenerated.
DO_FAMILIES=0
DO_UNIFIED=0
for spec in "${SPECS[@]}"; do
    case "$spec" in
        cmis) cargo fmt -p openxcvr-cmis; DO_FAMILIES=1 ;;
        sff-8636) cargo fmt -p openxcvr-sff8636; DO_FAMILIES=1 ;;
        sff-8472) cargo fmt -p openxcvr-sff8472; DO_FAMILIES=1 ;;
        cmis-lt-1.0) DO_FAMILIES=1 ;;
        unified) DO_UNIFIED=1 ;;
    esac
done
if [[ "$DO_FAMILIES" -eq 1 ]]; then
    if command -v gofmt >/dev/null 2>&1; then
        gofmt -w bindings/go/generated
    fi
    OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY=1 tools/regen-typescript.sh
fi
if [[ "$DO_UNIFIED" -eq 1 ]]; then
    rustfmt --edition 2021 crates/openxcvr/src/generated/unified/mod.rs
    rustfmt --edition 2021 bindings/c/unified-ffi/src/generated.rs
fi
echo "Done."
