#!/usr/bin/env bash
# Regenerate Go bindings for one or all specs.
# Usage: tools/regen-go.sh [spec...]
#   spec: cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified (omit for the binding trio)
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

SPECS=("$@")
if [[ ${#SPECS[@]} -eq 0 ]]; then
    SPECS=(cmis sff-8636 sff-8472)
fi
for spec in "${SPECS[@]}"; do
    case "$spec" in
        cmis|sff-8636|sff-8472|cmis-lt-1.0|unified) ;;
        *) echo "Unknown spec: $spec; expected cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified" >&2; exit 1 ;;
    esac
done

cd "$REPO_ROOT"
for spec in "${SPECS[@]}"; do
    case "$spec" in
        unified) out="$REPO_ROOT/bindings/go/unified" ;;
        *) out="$REPO_ROOT/bindings/go/generated" ;;
    esac
    echo "→ $spec → $out"
    cargo run -q -p openxcvr-codegen -- generate --spec "$spec" --lang go --out "$out"
    if [[ "$spec" != unified ]] && command -v gofmt >/dev/null 2>&1; then
        gofmt -w "$out"
    fi
done
echo "Done."
