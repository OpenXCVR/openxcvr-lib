#!/usr/bin/env bash
# Usage: tools/pre-release-verify.sh <commit> <dir>
# Public part of release verification. The clone stays at <dir> for inspection.
# The Go and Python suites use a native library built in the clone, as described
# in docs/testing.md (Unified native backend), not any installed library.
#
# The file mode check reads real modes in the source checkout and clone for
# regular files tracked at <commit>. Git stores executability, not 0600 vs 0644:
# a fresh checkout can mask bad source modes, or get them from a restrictive
# umask. We check the clone again after regeneration, whose equality gate checks
# contents but not modes. Candidate files absent from the source checkout (e.g.
# when verifying an older commit) are still checked in the clone.
#
# Excluded publication commands: check-publishable.py (full origin/main..HEAD
# and --content preflight) and pre-push hook installation/use belong to the
# publication checkout, not this detached clone. No export, git push, git tag
# creation, GitHub release, cargo publish, npm publish, twine upload or registry
# listing/upload. npm install && npm run build, python -m build, dotnet pack,
# gradle jar and Maven are separate package routes, not this recipe.
# CI-only fuzz, wider parity, Linux I2C, and platform artifact/package jobs are
# not replayed here. Semver runs only with a local tag baseline, as in CI; tools
# must already be installed (no cargo install cargo-semver-checks here).
# Maintainer-only uv venv/pip install is corpus maintenance, not release validation.
# check-generated-neutrality.py verify/recover requires qualified evidence;
# test_check_generated_neutrality.py is a separate synthetic CI suite.
set -euo pipefail

die() { printf 'pre-release-verify: %s\n' "$*" >&2; exit 2; }

run() {
    local step=$1 start=$SECONDS rc
    shift
    printf '\n==> %s:' "$step"
    printf ' %q' "$@"
    printf '\n'
    if "$@"; then
        printf 'PASS: %s (%ss)\n' "$step" "$((SECONDS - start))"
    else
        rc=$?
        printf 'FAIL: %s (exit %s, %ss)\n' "$step" "$rc" "$((SECONDS - start))" >&2
        exit "$rc"
    fi
}

empty_dir() (
    shopt -s dotglob nullglob
    local entries=("$1"/*)
    ((${#entries[@]} == 0))
)

check_modes() {
    python3 - "$@" <<'PY'
import os
from pathlib import Path
import stat
import subprocess
import sys

entries = subprocess.check_output(["git", "ls-tree", "-rz", "HEAD"]).split(b"\0")
tracked = [os.fsdecode(entry.split(b"\t", 1)[1]) for entry in entries
           if entry.startswith((b"100644 ", b"100755 "))]
failed = False
for directory in sys.argv[1:]:
    root = Path(directory).resolve()
    checked = missing = bad = 0
    for name in tracked:
        path = root / name
        try:
            mode = path.lstat().st_mode
        except FileNotFoundError:
            mode = 0
        if not stat.S_ISREG(mode):
            missing += 1
            if directory == ".":
                print(f"Missing tracked regular file: {str(path)!r}", file=sys.stderr)
                failed = True
            continue
        checked += 1
        if stat.S_IMODE(mode) == 0o600:
            print(f"Mode 0600: {str(path)!r}", file=sys.stderr)
            bad += 1
    print(f"{root}: {bad} mode-0600 files among {checked} tracked regular files checked"
          f" ({missing} candidate paths not present as regular files)")
    failed |= bad > 0
sys.exit(int(failed))
PY
}

prepare_synthetic_git_layout() {
    # The synthetic documentation suite resolves the component name from Git
    # metadata. Keep the caller's clone path and give its Git directory the
    # canonical parent name without needing any sibling checkouts.
    local canonical="$PWD/.worktrees/public-verification/openxcvr-lib"
    mkdir -p -- "$canonical" && git init --quiet --separate-git-dir "$canonical/.git"
}

[[ $# -eq 2 && -n $1 && -n $2 ]] || die "usage: $0 <commit> <dir>"
# Inherited git-local state (e.g. when invoked by a Git hook) must not redirect
# any operation on the clone back to the caller's index, worktree or objects.
git_local_vars=$(git rev-parse --local-env-vars)
while IFS= read -r name; do unset "$name"; done <<< "$git_local_vars"
source_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
source_git=$(git -C "$source_root" rev-parse --path-format=absolute --git-common-dir)
commit=$(git -C "$source_root" rev-parse --verify --end-of-options "$1^{commit}") ||
    die "not a commit in this repository: $1"

# Do not accept even a dangling symlink as a caller-supplied destination.
dest=$2
while [[ $dest != / && $dest == */ ]]; do dest=${dest%/}; done
[[ ! -L $dest ]] || die "destination is a symlink: $dest"
dest=$(realpath -m -- "$dest")
if [[ -e $dest ]] && { [[ ! -d $dest ]] || ! empty_dir "$dest"; }; then
    die "destination must not exist or must be an empty directory: $dest"
fi
trap 'printf "Clone path: %s\n" "$dest"' EXIT
printf 'Release candidate: %s\n' "$commit"
run 'Clone local Git directory' git clone --no-hardlinks --no-checkout -- "$source_git" "$dest"
cd -- "$dest"
run 'Detach at candidate' git checkout --detach "$commit"
export PYTHONDONTWRITEBYTECODE=1

run 'File modes (source and clone)' check_modes "$source_root" .
run 'Rust formatting' cargo fmt --check
run 'Rust workspace tests' cargo test --workspace
run 'Rust workspace clippy' cargo clippy --workspace --all-targets -- -D warnings
run 'Schema structure' python3 tools/validate-schemas.py
run 'Strict schema vocabulary' cargo test -p openxcvr-codegen --test strict_schema_vocabulary
run 'Schema validator tests' python3 tools/test_validate_schemas.py
run 'Regeneration equality' ./tools/check-regen-equality.sh --require-clean
run 'File modes (after regeneration)' check_modes .

run 'Canonical Git layout for synthetic tests' prepare_synthetic_git_layout
run 'Documentation validator tests' python3 -m unittest tools.test_check_docs

run 'Build unified binding test library' cargo build --locked -p openxcvr-unified --release --target-dir "$PWD/target"
case $(uname -s) in
    Darwin) native_library=libopenxcvr_unified.dylib ;;
    MINGW*|MSYS*|CYGWIN*) native_library=openxcvr_unified.dll ;;
    *) native_library=libopenxcvr_unified.so ;;
esac
export OPENXCVR_UNIFIED_LIBRARY="$PWD/target/release/$native_library"
run 'Locate unified binding test library' test -f "$OPENXCVR_UNIFIED_LIBRARY"
run 'Go vet and tests' bash -c 'cd bindings/go && go vet ./... && go test ./...'
run 'Python binding tests' bash -c 'cd bindings/python && pytest'
if [[ $(uname -s) == Linux ]]; then
    run 'C binding configure (rich + unified)' cmake -S bindings/c -B build/openxcvr-c -DCMAKE_BUILD_TYPE=Release -DOPENXCVR_C_RICH=ON -DOPENXCVR_C_UNIFIED=ON
else
    run 'C binding configure (unified)' cmake -S bindings/c -B build/openxcvr-c -DCMAKE_BUILD_TYPE=Release -DOPENXCVR_C_UNIFIED=ON -DOPENXCVR_C_RICH=OFF
fi
run 'C binding build' cmake --build build/openxcvr-c
run 'C binding CTest' ctest --test-dir build/openxcvr-c --output-on-failure
run 'Cargo deny' cargo deny check
baseline_tag=$(git tag --list 'v[0-9]*' --sort=-v:refname | head -n 1)
if [[ -n $baseline_tag ]]; then
    run "Cargo semver checks (baseline $baseline_tag)" cargo semver-checks --workspace --baseline-rev "$baseline_tag"
else
    printf 'SKIP: Cargo semver checks (no release tag baseline)\n'
fi
# As in publish-check.yml, resolve separately for the MSRV. The lockfile is
# ignored and stays in the clone; it is not a release input or committed file.
run 'Resolve MSRV dependencies' env CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo +stable generate-lockfile
run 'Check Rust 1.82 MSRV' cargo +1.82 check --workspace --all-targets
