#!/usr/bin/env bash
# Regenerate Rust bindings for one or all specs.
# Usage: tools/regen-rust.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | unified | (omit for all three plus unified)
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

regen_spec() {
    local spec="$1" crate="$2"
    local out="$REPO_ROOT/crates/$crate/src/generated"
    echo "→ $spec → $out"
    local core_out="$REPO_ROOT/crates/openxcvr-core/src/generated"
    mkdir -p "$core_out"
    "${CODEGEN[@]}" generate \
        --schemas "$REPO_ROOT/schemas" \
        --spec "$spec" \
        --out "$out" \
        --lang rust \
        --catalog-instances-out "$core_out/${spec//-/_}_instances.rs"
    # The Rust emitter writes unformatted code; format the regenerated crate so
    # the tracked generated/ files stay rustfmt-clean and the publish-check
    # `fmt` job (cargo fmt --all -- --check) stays green after every regen.
    echo "  fmt → $crate"
    cargo fmt -p "$crate"
}

regen_unified() {
    local out="$REPO_ROOT/crates/openxcvr/src/generated/unified"
    echo "→ unified → $out"
    "${CODEGEN[@]}" generate \
        --schemas "$REPO_ROOT/schemas" \
        --spec unified \
        --lang rust \
        --out "$out"
    echo "  fmt → openxcvr unified"
    rustfmt --edition 2021 "$out/mod.rs"
}

SPECS=("${@}")
if [[ ${#SPECS[@]} -eq 0 ]]; then
    SPECS=(cmis sff-8636 sff-8472 unified)
fi

cd "$REPO_ROOT"
CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi
for spec in "${SPECS[@]}"; do
    case "$spec" in
        cmis) regen_spec cmis openxcvr-cmis ;;
        sff-8636)  regen_spec sff-8636  openxcvr-sff8636 ;;
        sff-8472)  regen_spec sff-8472  openxcvr-sff8472 ;;
        unified) regen_unified ;;
        # Companion namespaces ship no Rust crate (schema + non-Rust
        # surfaces only); accept them as an explicit no-op so
        # tools/regen-all.sh <companion> regenerates every other surface.
        cmis-lt-1.0) echo "→ $spec → skipped (companion spec: no Rust crate)" ;;
        *) echo "Unknown spec: $spec" >&2; exit 1 ;;
    esac
done
echo "Done."
