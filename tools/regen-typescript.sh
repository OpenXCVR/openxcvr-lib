#!/usr/bin/env bash
# Regenerate TypeScript bindings for one or all specs, and refresh the
# OpenAPI-derived TypeScript types in bindings/typescript/generated/openapi/cmis.ts.
# Usage: tools/regen-typescript.sh [--install-deps] [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 (omit for the binding trio)
#
# Regeneration is fail-closed and never performs an implicit network `npm install`.
# Pre-install dependencies explicitly (or pass --install-deps /
# OPENXCVR_TS_INSTALL_DEPS=1, which uses `npm ci` when a lockfile is present or
# `npm install --no-package-lock` otherwise).
#
# Test overrides, not an operator mode: OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY=1
# skips cargo emission. OPENXCVR_OPENAPI_SCHEMA and OPENXCVR_TS_OPENAPI_OUT
# override the paths consumed by `npm run gen:types`.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

INSTALL_DEPS="${OPENXCVR_TS_INSTALL_DEPS:-0}"
SPECS=()
for arg in "$@"; do
    case "$arg" in
        --install-deps) INSTALL_DEPS=1 ;;
        *) SPECS+=("$arg") ;;
    esac
done

refresh_openapi_typescript_types() {
    local ts_dir="$REPO_ROOT/bindings/typescript"
    local bin="$ts_dir/node_modules/.bin/openapi-typescript"
    if [[ ! -x "$bin" ]]; then
        if [[ "$INSTALL_DEPS" != "1" ]]; then
            echo "error: openapi-typescript is not installed at $bin." >&2
            echo "Implicit npm install is disabled during regeneration; install dependencies explicitly with:" >&2
            echo "  (cd bindings/typescript && npm install --no-audit --no-fund --no-package-lock)" >&2
            echo "or re-run with --install-deps (or OPENXCVR_TS_INSTALL_DEPS=1)." >&2
            exit 1
        fi
        if ! command -v npm >/dev/null 2>&1; then
            echo "error: npm is required to regenerate bindings/typescript/generated/openapi/cmis.ts (openapi-typescript)." >&2
            echo "Install Node.js and npm before running TypeScript regeneration." >&2
            exit 1
        fi
        if [[ -f "$ts_dir/package-lock.json" ]]; then
            echo "→ npm ci (bindings/typescript) — openapi-typescript is not installed"
            ( cd "$ts_dir" && npm ci --no-audit --no-fund )
        else
            echo "→ npm install --no-package-lock (bindings/typescript) — openapi-typescript is not installed"
            ( cd "$ts_dir" && npm install --no-audit --no-fund --no-package-lock )
        fi
    elif ! command -v npm >/dev/null 2>&1; then
        echo "error: npm is required to regenerate bindings/typescript/generated/openapi/cmis.ts (openapi-typescript)." >&2
        echo "Install Node.js and npm before running TypeScript regeneration." >&2
        exit 1
    fi
    echo "→ openapi-typescript → ${OPENXCVR_TS_OPENAPI_OUT:-$ts_dir/generated/openapi/cmis.ts}"
    ( cd "$ts_dir" && npm run gen:types )
}

if [[ "${OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY:-}" == "1" ]]; then
    if [[ ${#SPECS[@]} -ne 0 ]]; then
        echo "Unknown argument in OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY mode: ${SPECS[*]}" >&2
        exit 1
    fi
    refresh_openapi_typescript_types
    exit 0
fi

cd "$REPO_ROOT"
CODEGEN=(cargo run -q -p openxcvr-codegen --)
if [[ -f "${OPENXCVR_CODEGEN_BIN:-}" && -x "$OPENXCVR_CODEGEN_BIN" ]]; then
    CODEGEN=("$OPENXCVR_CODEGEN_BIN")
    [[ "$OPENXCVR_CODEGEN_BIN" == */* ]] || CODEGEN=("./$OPENXCVR_CODEGEN_BIN")
fi

if [[ ${#SPECS[@]} -eq 0 ]]; then
    "${CODEGEN[@]}" generate --all --lang typescript
else
    for spec in "${SPECS[@]}"; do
        case "$spec" in
            cmis|sff-8636|sff-8472|cmis-lt-1.0) ;;
            *) echo "Unknown spec: $spec" >&2; exit 1 ;;
        esac
    done
    printf -v spec_set '%s,' "${SPECS[@]}"
    "${CODEGEN[@]}" generate --spec-set "${spec_set%,}" --lang typescript
fi

# After cargo, so a page regen cannot leave the OpenAPI-derived artifact stale.
refresh_openapi_typescript_types
echo "Done."
