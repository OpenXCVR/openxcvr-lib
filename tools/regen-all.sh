#!/usr/bin/env bash
# Regenerate all nine binding language surfaces and the Markdown reference.
# Usage: tools/regen-all.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified | (omit for the binding trio plus unified)
# With no spec names, Markdown renders every schemas/*/_index.yaml namespace.
# Binding languages stay on CMIS, SFF-8636 and SFF-8472.
# Regenerating any of those families also refreshes the shared C volatility table.
# `unified` is never forwarded to a family loop. It runs one unified step:
# the Rust surface, then the c, python, go and php emitters, then the
# Markdown support matrix (`--lang markdown --spec unified`).
# OPENXCVR_CODEGEN_BIN can point to an already built executable (paths are
# resolved from the repository root).
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

REQUESTED=("${@}")
FAMILIES=()
DO_UNIFIED=0
if [[ ${#REQUESTED[@]} -eq 0 ]]; then
    FAMILIES=(cmis sff-8636 sff-8472)
    DO_UNIFIED=1
else
    for spec in "${REQUESTED[@]}"; do
        case "$spec" in
            cmis|sff-8636|sff-8472|cmis-lt-1.0) FAMILIES+=("$spec") ;;
            unified) DO_UNIFIED=1 ;;
            *)
                echo "Unknown spec: $spec; expected cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified" >&2
                exit 1
                ;;
        esac
    done
fi

echo "regen-all families: ${FAMILIES[*]:-<none>}; unified step: $DO_UNIFIED"

cd "$REPO_ROOT"
if [[ -z ${OPENXCVR_CODEGEN_BIN:-} ]]; then
    target_dir="${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-target}}"
    cargo build --release -p openxcvr-codegen --target-dir "$target_dir"
    OPENXCVR_CODEGEN_BIN="$target_dir/release/openxcvr-codegen"
    if [[ ! -x "$OPENXCVR_CODEGEN_BIN" && -x "$OPENXCVR_CODEGEN_BIN.exe" ]]; then
        OPENXCVR_CODEGEN_BIN+=.exe
    fi
fi
if [[ "$OPENXCVR_CODEGEN_BIN" != */* ]]; then
    OPENXCVR_CODEGEN_BIN="./$OPENXCVR_CODEGEN_BIN"
fi
if [[ ! -f "$OPENXCVR_CODEGEN_BIN" || ! -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    echo "Not an executable OPENXCVR_CODEGEN_BIN: $OPENXCVR_CODEGEN_BIN" >&2
    exit 1
fi
export OPENXCVR_CODEGEN_BIN

if [[ ${#FAMILIES[@]} -gt 0 ]]; then
    # typescript also refreshes bindings/typescript/generated/openapi/cmis.ts
    # (openapi-typescript). That file is not a cargo --lang typescript output.
    for lang in rust python typescript java csharp openapi markdown; do
        if [[ "$lang" == markdown && ${#REQUESTED[@]} -eq 0 ]]; then
            "$REPO_ROOT/tools/regen-markdown.sh"
        else
            "$REPO_ROOT/tools/regen-$lang.sh" "${FAMILIES[@]}"
        fi
    done

    for spec in "${FAMILIES[@]}"; do
        for lang in c go php; do
            case "$lang" in
                c) OUT="$REPO_ROOT/bindings/c/generated" ;;
                go) OUT="$REPO_ROOT/bindings/go/generated" ;;
                php) OUT="$REPO_ROOT/bindings/php/src/Generated" ;;
            esac
            echo "→ $spec ($lang) → $OUT"
            "$OPENXCVR_CODEGEN_BIN" generate \
                --spec "$spec" \
                --lang "$lang" \
                --out "$OUT"
            if [[ "$lang" == "go" ]] && command -v gofmt >/dev/null 2>&1; then
                gofmt -w "$OUT"
            fi
        done
    done
    for spec in "${FAMILIES[@]}"; do
        case "$spec" in
            cmis|sff-8636|sff-8472)
                echo "→ volatility (c, all three families) → $REPO_ROOT/bindings/c/generated/volatility"
                "$OPENXCVR_CODEGEN_BIN" generate-volatility \
                    --out "$REPO_ROOT/bindings/c/generated"
                break
                ;;
        esac
    done
fi

if [[ $DO_UNIFIED -eq 1 ]]; then
    "$REPO_ROOT/tools/regen-rust.sh" unified
    for lang in c python go php; do
        case "$lang" in
            c) OUT="$REPO_ROOT/bindings/c" ;;
            python) OUT="$REPO_ROOT/bindings/python/openxcvr/_generated" ;;
            go) OUT="$REPO_ROOT/bindings/go/unified" ;;
            php) OUT="$REPO_ROOT/bindings/php/src/Unified/Generated" ;;
        esac
        echo "→ unified ($lang) → $OUT"
        "$OPENXCVR_CODEGEN_BIN" generate \
            --schemas "$REPO_ROOT/schemas" \
            --spec unified \
            --lang "$lang" \
            --out "$OUT"
        if [[ "$lang" == c ]]; then
            rustfmt --edition 2021 "$OUT/unified-ffi/src/generated.rs"
        fi
    done
    echo "→ unified (markdown) → $REPO_ROOT/docs/reference"
    "$OPENXCVR_CODEGEN_BIN" generate \
        --schemas "$REPO_ROOT/schemas" \
        --spec unified \
        --lang markdown \
        --out "$REPO_ROOT/docs/reference"
fi
echo "Done."
