#!/usr/bin/env bash
# Local developer checks; hosted parity remains the release acceptance gate.
set -euo pipefail

suites=(rust c schemas docs python go typescript java csharp php regen)
usage() {
    cat <<'USAGE'
Usage: tools/check-all.sh --local [--only SUITE ...]
       tools/check-all.sh --list | --help

Check the current checkout. With no --only, run every local suite and report
missing optional SDKs as NOT RUN with their parity CI jobs. A failing suite or
missing required input/tool makes the runner exit nonzero.

The docs suite needs a single *manifest.toml under OPENXCVR_LIB_INPUTS/docs/
or a readable worktree-local docs/*manifest.toml. The schema suite invokes
  cargo run -q -p openxcvr-codegen -- validate --schemas schemas
and its synthetic tests. Full regeneration requires Node.js/npm even when
TypeScript parity is not selected. C and writing binding/regen suites build
outside the worktree. Cargo uses its normal target directory (or CARGO_TARGET_DIR).
USAGE
}

unified_library_name() {
    case $(uname -s) in
        Darwin) printf '%s\n' libopenxcvr_unified.dylib ;;
        MINGW*|MSYS*|CYGWIN*) printf '%s\n' openxcvr_unified.dll ;;
        *) printf '%s\n' libopenxcvr_unified.so ;;
    esac
}

selected=()
local_mode=false
while (($#)); do
    case $1 in
        --local) local_mode=true ;;
        --only)
            if (($# < 2)); then echo 'error: --only needs a suite' >&2; exit 2; fi
            shift
            if [[ $1 != *[[:space:]]* && " ${suites[*]} " == *" $1 "* ]]; then
                selected+=("$1")
            else
                echo "error: unknown suite: $1 (see --list)" >&2; exit 2
            fi
            ;;
        --list) printf '%s\n' "${suites[@]}"; exit 0 ;;
        --unified-lib-name) unified_library_name; exit 0 ;;
        --help|-h) usage; exit 0 ;;
        *) echo "error: unexpected argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done
if ! $local_mode; then usage >&2; exit 2; fi
if ((${#selected[@]} == 0)); then selected=("${suites[@]}"); fi

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
unset TMPDIR OPENXCVR_UNIFIED_GOLDENS
export PYTHONDONTWRITEBYTECODE=1
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}
[[ $CARGO_TARGET_DIR == /* ]] || CARGO_TARGET_DIR=$root/$CARGO_TARGET_DIR
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
stage=$scratch/checkout

require_tools() {
    local tool
    for tool; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            echo "error: required tool not found: $tool" >&2
            return 1
        fi
    done
}

# Regeneration overwrites outputs and SDKs can leave package/build files. Use
# an isolated snapshot of the current contents (not HEAD), including edits
# and non-ignored new inputs. Keep it a Git checkout for the equality gate.
prepare_stage() {
    [[ -f $stage/.ready ]] && return 0
    rm -rf -- "$stage"
    require_tools git tar
    mkdir "$stage"
    git ls-files --cached --others --exclude-standard -z | while IFS= read -r -d '' path; do
        if [[ -e $path || -L $path ]]; then printf '%s\0' "$path"; fi
    done | tar -cf - --null -T - | tar -xf - -C "$stage"
    git -C "$stage" init -q
    git -C "$stage" add -f --all
    : >"$stage/.ready"
}

run_rust() {
    require_tools cargo
    cargo fmt --check
    cargo test --workspace
    cargo clippy --workspace --all-targets -- -D warnings
}

run_c() {
    require_tools cmake ctest
    local cmake_args=(-DCMAKE_BUILD_TYPE=Release)
    if [[ $(uname -s) == Linux ]]; then
        require_tools cargo
        cmake_args+=(-DOPENXCVR_C_RICH=ON)
    fi
    cmake -S bindings/c -B "$scratch/c" "${cmake_args[@]}"
    cmake --build "$scratch/c" --parallel "$CARGO_BUILD_JOBS"
    ctest --test-dir "$scratch/c" --output-on-failure --no-tests=error
}

run_schemas() {
    require_tools cargo python3
    cargo run -q -p openxcvr-codegen -- validate --schemas schemas
    python3 tools/test_validate_schemas.py
}

run_docs() {
    require_tools git python3
    local docs_dir=docs
    if [[ -n ${OPENXCVR_LIB_INPUTS:-} ]]; then
        docs_dir=$OPENXCVR_LIB_INPUTS/docs
    fi
    local manifests=()
    if [[ -d $docs_dir ]]; then
        local prev_nullglob=0 prev_dotglob=0
        shopt -q nullglob && prev_nullglob=1
        shopt -q dotglob && prev_dotglob=1
        shopt -s nullglob dotglob
        manifests=("$docs_dir"/*manifest.toml)
        ((prev_nullglob)) || shopt -u nullglob
        ((prev_dotglob)) || shopt -u dotglob
    fi
    if ((${#manifests[@]} != 1)) || [[ ! -f ${manifests[0]} || ! -r ${manifests[0]} ]]; then
        echo "error: required documentation manifest is not readable (expected a single *manifest.toml in $docs_dir)" >&2
        echo 'Set OPENXCVR_LIB_INPUTS to the coordinator lib/ directory.' >&2
        return 1
    fi
    local manifest=${manifests[0]}
    python3 -m unittest tools.test_check_docs
    python3 tools/check-docs.py --manifest "$manifest" --project
    python3 tools/check-docs.py --manifest "$manifest" --workspace
}

build_native() {
    require_tools cargo
    local library
    library=$(unified_library_name)
    # Build from this checkout, never use some other installed version.
    cargo build -p openxcvr-unified --release
    export OPENXCVR_UNIFIED_LIBRARY=$CARGO_TARGET_DIR/release/$library
    if [[ ! -f $OPENXCVR_UNIFIED_LIBRARY ]]; then
        echo "error: native library not found: $OPENXCVR_UNIFIED_LIBRARY" >&2
        return 1
    fi
}

run_python() {
    build_native
    cd bindings/python
    python3 -m pytest -q -p no:cacheprovider tests/
}

run_go() {
    build_native
    cd bindings/go
    CGO_ENABLED=1 go test -count=1 ./...
}

run_typescript() {
    prepare_stage
    cmp LICENSE "$stage/bindings/typescript/LICENSE"
    cd "$stage/bindings/typescript"
    npm install --no-audit --no-fund --no-package-lock
    npm test
}

run_java() {
    prepare_stage
    cd "$stage/bindings/java"
    gradle build
    mvn -B package
    bash consumer-check/run-consumer-check.sh
}

run_csharp() {
    prepare_stage
    cd "$stage/bindings/csharp"
    dotnet build
    dotnet test tests/OpenXcvr.Transceivers.Tests/OpenXcvr.Transceivers.Tests.csproj
    bash tests/consumer-check/run-consumer-check.sh
}

run_php() {
    build_native
    prepare_stage
    cd "$stage/bindings/php"
    composer install --no-interaction --no-progress
    ./vendor/bin/phpunit
}

run_regen() {
    require_tools cargo python3 rustfmt node npm
    prepare_stage
    cd "$stage"
    if [[ -f bindings/typescript/package.json && ! -x bindings/typescript/node_modules/.bin/openapi-typescript ]]; then
        ( cd bindings/typescript && npm install --no-audit --no-fund --no-package-lock )
    fi
    tools/check-regen-equality.sh --allow-dirty
}

missing_tools() {
    local tool
    for tool; do
        command -v "$tool" >/dev/null 2>&1 || printf '%s ' "$tool"
    done
    return 0
}

optional_reason() {
    local missing=
    case $1 in
        python)
            if ! command -v python3 >/dev/null 2>&1; then
                missing='python3/pytest '
            elif [[ $(python3 -c 'import importlib.util; print(importlib.util.find_spec("pytest") is None)' 2>/dev/null) == True ]]; then
                missing='pytest '
            fi ;;
        go)
            missing=$(missing_tools go)
            case $(uname -s) in
                Linux|Darwin) ;;
                *) echo 'native Go parity requires Linux or macOS'; return ;;
            esac ;;
        typescript) missing=$(missing_tools node npm) ;;
        java) missing=$(missing_tools java javac gradle mvn) ;;
        csharp) missing=$(missing_tools dotnet) ;;
        php) missing=$(missing_tools php composer) ;;
    esac
    if [[ -n $missing ]]; then printf 'missing %s' "${missing% }"; fi
    if [[ $1 == php && $missing == *'composer '* ]]; then
        printf ' (needed to install PHPUnit)'
    fi
}

passed=0 failed=0 skipped=0
summary=()
for suite in "${selected[@]}"; do
    echo "=== $suite ==="
    reason=$(optional_reason "$suite")
    if [[ -n $reason ]]; then
        result="NOT RUN ($reason; CI job parity / $suite)"
        skipped=$((skipped + 1))
    else
        # Keep reporting all suite statuses, but abort each suite on its
        # first failure. An if-condition would disable errexit in the suite.
        set +e
        (set -e; "run_$suite")
        rc=$?
        set -e
        if ((rc == 0)); then
            result=PASS
            passed=$((passed + 1))
        else
            result="FAIL (exit $rc)"
            failed=$((failed + 1))
        fi
    fi
    echo "$suite: $result"
    summary+=("$suite: $result")
done

printf '\nLocal check summary (not a substitute for hosted parity):\n'
printf '  %s\n' "${summary[@]}"
printf 'Result: %d passed, %d failed, %d not run.\n' "$passed" "$failed" "$skipped"
((failed == 0))
