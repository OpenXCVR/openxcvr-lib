#!/usr/bin/env bash
# Regenerate Rust bindings for one or all specs.
# Usage: tools/regen-rust.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | unified | cmis-lt-1.0 (omit for all three plus unified)
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi

if [[ -d "$REPO_ROOT/crates/openxcvr-core/src" ]]; then
    mkdir -p "$REPO_ROOT/crates/openxcvr-core/src/generated"
fi

if [[ $# -eq 0 ]]; then
    "${CODEGEN[@]}" generate --all --lang rust
    FMT_SPECS=(cmis sff-8636 sff-8472 unified)
else
    REQ_SPECS=()
    FMT_SPECS=()
    for spec in "$@"; do
        case "$spec" in
            cmis|sff-8636|sff-8472|unified)
                REQ_SPECS+=("$spec")
                FMT_SPECS+=("$spec")
                ;;
            # Companion namespaces ship no Rust crate (schema + non-Rust
            # surfaces only); accept them as an explicit no-op.
            cmis-lt-1.0)
                echo "→ $spec → skipped (companion spec: no Rust crate)"
                ;;
            *) echo "Unknown spec: $spec" >&2; exit 1 ;;
        esac
    done
    if [[ ${#REQ_SPECS[@]} -gt 0 ]]; then
        printf -v spec_set '%s,' "${REQ_SPECS[@]}"
        "${CODEGEN[@]}" generate --spec-set "${spec_set%,}" --lang rust
    fi
fi

for spec in "${FMT_SPECS[@]}"; do
    case "$spec" in
        cmis) cargo fmt -p openxcvr-cmis ;;
        sff-8636) cargo fmt -p openxcvr-sff8636 ;;
        sff-8472) cargo fmt -p openxcvr-sff8472 ;;
        unified)
            if [[ -f "$REPO_ROOT/crates/openxcvr/src/generated/unified/mod.rs" ]]; then
                rustfmt --edition 2021 crates/openxcvr/src/generated/unified/mod.rs
            fi
            ;;
    esac
done
echo "Done."
