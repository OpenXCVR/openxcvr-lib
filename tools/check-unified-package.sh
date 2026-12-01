#!/usr/bin/env bash
# check-unified-package.sh -- package-level proof for the unified C library.
#
# It configures bindings/c with -DOPENXCVR_C_UNIFIED=ON -DOPENXCVR_C_RICH=OFF
# (so macOS and Windows never load rich.cmake's Linux-only checks), builds it,
# installs it into a temporary prefix, and then compiles and runs a small C
# consumer against the installed header and the installed
# openxcvr-unified.pc, once linked against the static archive and once
# against the shared library. The consumer opens a fixture capture the way
# bindings/c/tests/unified_identity.c does (openxcvr_unified_open_path on the
# fixture stem, then openxcvr_unified_read_identity) and prints the vendor
# name and part number; this script requires both printed identities to be
# non-empty and identical.
#
# Usage: tools/check-unified-package.sh [work-dir] [-- extra cmake args...]
#   work-dir  Directory holding the build tree, install prefix and consumer.
#             Default: a mktemp directory under ${RUNNER_TEMP:-${TMPDIR:-/tmp}},
#             removed on exit. A caller-supplied work-dir is left in place;
#             each run adds a new consumers.XXXXXX directory to it and
#             deletes nothing the caller put there.
# Extra CMake arguments (the generator and toolchain flags the Windows/Ninja
# and macOS cross legs need) may also be supplied whitespace-separated in
# OPENXCVR_CMAKE_ARGS; arguments containing spaces must use the `--` form.
#
# Platform notes, following bindings/c/tests/installed_unified.py and
# bindings/c/cmake/unified.cmake:
#   * Windows: unified requires Ninja and GNU-style Clang targeting
#     x86_64-pc-windows-msvc (not cl or clang-cl), and the consumer uses the
#     same driver flags installed_unified.py uses (--target, lld-link,
#     -nostdlib, the dynamic MSVC CRT). pkg-config (native pkgconf) is used
#     when it resolves the installed prefix as a native path; otherwise
#     the Windows branch gets flags directly from the installed package
#     layout and .pc file. The installed DLL is found by putting the
#     prefix's bin directory on PATH.
#   * macOS x86_64 cross: set OPENXCVR_RUN_WRAPPER="arch -x86_64" to run the
#     x86_64 consumers under Rosetta 2, or OPENXCVR_PACKAGE_CHECK_LINK_ONLY=1
#     to compile and link both consumers without running them (the caller
#     says why in its own log); identities are not compared in link-only mode.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$script_dir/.." && pwd)"
work_root=""
own_work_root=0
cmake_cli_args=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --)
            shift
            cmake_cli_args=("$@")
            break
            ;;
        *)
            if [[ -n "$work_root" ]]; then
                echo "usage: $0 [work-dir] [-- extra cmake args...]" >&2
                exit 2
            fi
            work_root="$1"
            shift
            ;;
    esac
done

if [[ -z "$work_root" ]]; then
    temp_base="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
    work_root="$(mktemp -d "$temp_base/openxcvr-unified-package.XXXXXX")"
    own_work_root=1
else
    mkdir -p "$work_root"
    work_root="$(cd "$work_root" && pwd)"
fi
# Set while the installed static archive is moved aside for the shared link;
# the exit trap puts it back so a failed link never leaves the prefix
# without its archive (a caller-supplied work-dir is kept).
static_aside=""
static_home=""
restore_static_archive() {
    if [[ -n "$static_aside" && -e "$static_aside" ]]; then
        mv "$static_aside" "$static_home"
    fi
    static_aside=""
}
cleanup() {
    restore_static_archive
    if [[ "$own_work_root" -eq 1 ]]; then
        rm -rf "$work_root"
    fi
}
trap cleanup EXIT

uname_s="$(uname -s)"
exe_suffix=""
case "$uname_s" in
    Linux*)
        platform="linux"
        static_rel="lib/libopenxcvr_unified.a"
        shared_rel="lib/libopenxcvr_unified.so"
        ;;
    Darwin*)
        platform="darwin"
        static_rel="lib/libopenxcvr_unified.a"
        shared_rel="lib/libopenxcvr_unified.dylib"
        ;;
    MINGW*|MSYS*|CYGWIN*)
        platform="windows"
        static_rel="lib/openxcvr_unified_static.lib"
        shared_rel="bin/openxcvr_unified.dll"
        exe_suffix=".exe"
        ;;
    *)
        echo "check-unified-package: unsupported platform '$uname_s'" >&2
        exit 1
        ;;
esac
if [[ "$platform" == "windows" ]] && command -v cygpath >/dev/null 2>&1; then
    # Native CMake, pkg-config and Clang do not take Git Bash /d/... paths:
    # use mixed D:/... paths for the checkout and the work directory.
    repo_root="$(cygpath -m "$repo_root")"
    work_root="$(cygpath -m "$work_root")"
fi
source_dir="$repo_root/bindings/c"
fixture="$repo_root/tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0"
build_dir="$work_root/build"
prefix="$work_root/prefix"
consumer_src="$work_root/unified_package_consumer.c"
static_output_file="$work_root/static-identity.txt"
shared_output_file="$work_root/shared-identity.txt"
# Only the Windows .pc is relocatable (prefix=${pcfiledir}/../.., which
# pkgconf escapes); elsewhere it records the configure-time prefix verbatim,
# so a prefix containing whitespace cannot be expressed to pkg-config.
if [[ "$platform" != "windows" && "$work_root" =~ [[:space:]] ]]; then
    echo "check-unified-package: work-dir '$work_root' contains whitespace; on $platform the installed openxcvr-unified.pc records the install prefix unescaped, so choose a work-dir without spaces" >&2
    exit 2
fi
# The consumers and the moved-aside archive live in a new, uniquely named
# directory this run creates empty (nothing existing is removed), so nothing
# a caller left in the work-dir can sit next to the executables (Windows
# searches the executable's directory for DLLs first) or collide with the
# archive's aside path.
consumer_dir="$(mktemp -d "$work_root/consumers.XXXXXX")"
static_exe="$consumer_dir/consumer-static$exe_suffix"
shared_exe="$consumer_dir/consumer-shared$exe_suffix"

cmake_args=(
    -DCMAKE_BUILD_TYPE=Release
    "-DCMAKE_INSTALL_PREFIX=$prefix"
    -DOPENXCVR_C_UNIFIED=ON
    -DOPENXCVR_C_RICH=OFF
)
if [[ -n "${OPENXCVR_CMAKE_ARGS:-}" ]]; then
    read -r -a env_cmake_args <<< "$OPENXCVR_CMAKE_ARGS"
    cmake_args+=("${env_cmake_args[@]}")
fi
if [[ ${#cmake_cli_args[@]} -gt 0 ]]; then
    cmake_args+=("${cmake_cli_args[@]}")
fi

run_wrapper=()
if [[ -n "${OPENXCVR_RUN_WRAPPER:-}" ]]; then
    read -r -a run_wrapper <<< "$OPENXCVR_RUN_WRAPPER"
fi
link_only=0
if [[ "${OPENXCVR_PACKAGE_CHECK_LINK_ONLY:-}" == "1" ]]; then
    link_only=1
fi

cat > "$consumer_src" <<'EOF'
#include <openxcvr/unified.h>
#include <stdio.h>

int main(int argc, char **argv) {
    openxcvr_unified_xcvr *xcvr = NULL;
    openxcvr_unified_identity *identity = NULL;
    openxcvr_unified_error *error = NULL;
    int32_t rc;

    if (argc != 2) {
        fprintf(stderr, "usage: %s <fixture-stem>\n", argv[0]);
        return 2;
    }
    rc = openxcvr_unified_open_path(argv[1], NULL, &xcvr, &error);
    if (rc != 0) {
        if (error != NULL && error->message.data != NULL) {
            fprintf(stderr, "open_path failed (%d): %.*s\n", (int)rc,
                    (int)error->message.len, error->message.data);
        } else {
            fprintf(stderr, "open_path failed (%d)\n", (int)rc);
        }
        openxcvr_unified_error_free(error);
        return 1;
    }
    rc = openxcvr_unified_read_identity(xcvr, &identity, &error);
    if (rc != 0 || identity == NULL) {
        if (error != NULL && error->message.data != NULL) {
            fprintf(stderr, "read_identity failed (%d): %.*s\n", (int)rc,
                    (int)error->message.len, error->message.data);
        } else {
            fprintf(stderr, "read_identity failed (%d)\n", (int)rc);
        }
        openxcvr_unified_error_free(error);
        openxcvr_unified_close(xcvr);
        return 1;
    }
    if (identity->vendor_name.data == NULL || identity->vendor_name.len == 0 ||
        identity->part_number.data == NULL || identity->part_number.len == 0) {
        fprintf(stderr, "identity has an empty vendor name or part number\n");
        openxcvr_unified_identity_free(identity);
        openxcvr_unified_close(xcvr);
        return 1;
    }
    printf("vendor_name=%.*s\n", (int)identity->vendor_name.len,
           identity->vendor_name.data);
    printf("part_number=%.*s\n", (int)identity->part_number.len,
           identity->part_number.data);
    openxcvr_unified_identity_free(identity);
    openxcvr_unified_close(xcvr);
    return 0;
}
EOF

echo "check-unified-package: platform=$platform work-dir=$work_root"
echo "check-unified-package: configuring bindings/c with -DOPENXCVR_C_UNIFIED=ON -DOPENXCVR_C_RICH=OFF"
cmake -S "$source_dir" -B "$build_dir" "${cmake_args[@]}"
echo "check-unified-package: building the unified package layout"
cmake --build "$build_dir" --parallel
echo "check-unified-package: installing into $prefix"
cmake --install "$build_dir" --prefix "$prefix"

for required in \
    "include/openxcvr/unified.h" \
    "$static_rel" \
    "$shared_rel" \
    "lib/pkgconfig/openxcvr-unified.pc"; do
    if [[ ! -f "$prefix/$required" ]]; then
        echo "check-unified-package: installed package is missing $required" >&2
        exit 1
    fi
done
echo "check-unified-package: installed package layout:"
ls -l "$prefix/include/openxcvr/unified.h" "$prefix/$static_rel" \
    "$prefix/$shared_rel" "$prefix/lib/pkgconfig/openxcvr-unified.pc"

# The C compiler (and, on Windows, its target) that configured the build is
# the consumer compiler, exactly as installed_unified.py receives it.
compiler="$(sed -n 's/^CMAKE_C_COMPILER:[^=]*=//p' "$build_dir/CMakeCache.txt" | head -n 1)"
compiler="${compiler%$'\r'}"
if [[ -z "$compiler" ]]; then
    compiler="${CC:-cc}"
fi
compiler_target="$(sed -n 's/^CMAKE_C_COMPILER_TARGET:[^=]*=//p' "$build_dir/CMakeCache.txt" | head -n 1)"
compiler_target="${compiler_target%$'\r'}"
driver_flags=()
if [[ "$platform" == "windows" ]]; then
    if [[ -z "$compiler_target" ]]; then
        compiler_target="x86_64-pc-windows-msvc"
    fi
    # Same GNU-style Clang driver flags as installed_unified.py: MSVC ABI,
    # lld-link, and the dynamic MSVC CRT the Rust archive is built against.
    # Link kernel32 so the CRT startup in the shared consumer resolves Win32
    # entry calls even though Libs (non-static) omits Libs.private.
    driver_flags=("--target=$compiler_target" -fuse-ld=lld-link -nostdlib
                  -fms-runtime-lib=dll -D_CRT_SECURE_NO_WARNINGS)
fi

# Split a flag string into split_result the way a shell would: pkg-config
# escapes spaces in paths as "\ ", so plain word splitting would break a
# prefix such as "C:/Program Files/...". xargs honours backslash escapes and
# quotes (bash 3.2 compatible: no mapfile, no namerefs).
split_result=()
split_flags() {
    split_result=()
    [[ -n "${1//[[:space:]]/}" ]] || return 0
    local flags="${1//$'\r'/}" word
    if [[ "$platform" == "windows" ]]; then
        # Convert path separators before xargs, leaving escaped whitespace
        # and quotes intact. Repeat for adjacent backslashes.
        flags="$(sed -E ':path; s#\\([^[:space:]"'"'"']|$)#/\1#g; t path' <<< "$flags")"
    fi
    while IFS= read -r -d '' word; do
        split_result+=("$word")
    done < <(printf '%s\n' "$flags" | xargs printf '%s\0')
}

pc_dir="$prefix/lib/pkgconfig"
pc_file="$pc_dir/openxcvr-unified.pc"
static_flag_words=()
shared_link_flags=()
unset PKG_CONFIG_PATH
export PKG_CONFIG_LIBDIR="$pc_dir"
use_pkg_config=0
native_drive_path='^[A-Za-z]:[/\\]'
if command -v pkg-config >/dev/null 2>&1; then
    if ! pc_prefix="$(pkg-config --variable=prefix openxcvr-unified)"; then
        echo "check-unified-package: pkg-config could not read the installed prefix" >&2
    else
        pc_prefix="${pc_prefix%$'\r'}"
        if [[ "$platform" != "windows" ]]; then
            resolved_pc_prefix="$(cd "$pc_prefix" && pwd)"
            resolved_prefix="$(cd "$prefix" && pwd)"
            if [[ "$resolved_pc_prefix" != "$resolved_prefix" ]]; then
                echo "check-unified-package: pkg-config prefix '$pc_prefix' is not the install prefix '$prefix'" >&2
                exit 1
            fi
            use_pkg_config=1
        elif [[ ! "$pc_prefix" =~ $native_drive_path ]]; then
            echo "check-unified-package: pkg-config prefix '$pc_prefix' is not a native Windows drive path" >&2
        else
            pc_prefix_unescaped="${pc_prefix//\\ / }"
            if ! resolved_pc_prefix="$(cygpath -m "$pc_prefix_unescaped")" || [[ "$resolved_pc_prefix" != "$prefix" ]]; then
                echo "check-unified-package: pkg-config prefix '$pc_prefix' does not normalize to '$prefix'" >&2
            else
                use_pkg_config=1
            fi
        fi
    fi
else
    echo "check-unified-package: pkg-config not found" >&2
fi
if [[ "$use_pkg_config" -eq 1 ]]; then
    echo "check-unified-package: pkg-config prefix for openxcvr-unified: $pc_prefix"
    static_flags="$(pkg-config --static --cflags --libs openxcvr-unified)"
    split_flags "$static_flags"
    static_flag_words=(${split_result[@]+"${split_result[@]}"})
    shared_flags="$(pkg-config --cflags --libs openxcvr-unified)"
    split_flags "$shared_flags"
    shared_link_flags=(${split_result[@]+"${split_result[@]}"})
elif [[ "$platform" == "windows" ]]; then
    # Use the installed package layout and .pc file directly. unified.cmake
    # has already checked that the compiler is the GNU-style Clang driver.
    # Built as arrays so a prefix containing spaces stays one argument.
    shared_link_flags=("-I$prefix/include" "-L$prefix/lib" -lopenxcvr_unified)
    split_flags "$(sed -n 's/^Libs\.private:[[:space:]]*//p' "$pc_file")"
    static_flag_words=("${shared_link_flags[@]}" ${split_result[@]+"${split_result[@]}"})
    echo "check-unified-package: using explicit flags from $pc_file"
else
    echo "check-unified-package: working pkg-config is required on this platform" >&2
    exit 1
fi

# pkg-config's -lopenxcvr_unified resolves to the shared library, so the
# static link names the installed archive explicitly and drops the -l flag,
# as installed_unified.py does.
static_link_flags=()
for flag in ${static_flag_words[@]+"${static_flag_words[@]}"}; do
    if [[ "$flag" != "-lopenxcvr_unified" ]]; then
        static_link_flags+=("$flag")
    fi
done
for flag in ${shared_link_flags[@]+"${shared_link_flags[@]}"}; do
    case "$flag" in
        *.a|*.lib)
            echo "check-unified-package: shared pkg-config flags name an archive: $flag" >&2
            exit 1
            ;;
    esac
done
if [[ "$platform" == "windows" ]]; then
    shared_link_flags+=(-lkernel32)
else
    shared_link_flags+=("-Wl,-rpath,$prefix/lib")
fi

compile_consumer() {
    local output_exe="$1"
    shift
    if [[ "$platform" == "windows" ]]; then
        MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' "$compiler" \
            ${driver_flags[@]+"${driver_flags[@]}"} -std=c99 -Wall -Wextra \
            -Werror -pedantic -UNDEBUG "$consumer_src" -o "$output_exe" "$@"
    else
        "$compiler" ${driver_flags[@]+"${driver_flags[@]}"} -std=c99 -Wall -Wextra \
            -Werror -pedantic -UNDEBUG "$consumer_src" -o "$output_exe" "$@"
    fi
}

echo "check-unified-package: compiling the static consumer against $prefix/$static_rel"
compile_consumer "$static_exe" "$prefix/$static_rel" ${static_link_flags[@]+"${static_link_flags[@]}"}

# Prove the shared link does not silently use the static archive: move the
# archive aside while the shared consumer links, then restore it.
# The exit trap restores it if the shared link fails.
static_home="$prefix/$static_rel"
static_aside="$consumer_dir/static-archive.aside"
mv "$static_home" "$static_aside"
echo "check-unified-package: compiling the shared consumer (static archive moved aside)"
compile_consumer "$shared_exe" ${shared_link_flags[@]+"${shared_link_flags[@]}"}
restore_static_archive

# Run the consumers without inherited loader overrides, so the shared
# consumer can only find the library through its own rpath (Linux, macOS) or
# the prefix's bin directory on PATH (Windows), never another installation.
# Every inherited LD_* and DYLD_* variable is removed (DYLD_ROOT_PATH,
# DYLD_FRAMEWORK_PATH and DYLD_IMAGE_SUFFIX included), not a fixed list.
clean_env=(env)
while IFS= read -r name; do
    case "$name" in
        LD_*|DYLD_*) clean_env+=(-u "$name") ;;
    esac
done < <(compgen -e)
if [[ "$platform" == "linux" ]] && command -v ldd >/dev/null 2>&1; then
    loaded="$("${clean_env[@]}" ldd "$shared_exe" \
        | sed -n 's/^[[:space:]]*libopenxcvr_unified[^[:space:]]* => \(.*\) (0x[0-9a-f]*)$/\1/p' \
        | head -n 1)"
    expected_dir="$(cd "$prefix/lib" && pwd -P)"
    if [[ -z "$loaded" || "$(dirname "$(readlink -f "$loaded")")" != "$expected_dir" ]]; then
        echo "check-unified-package: shared consumer resolves libopenxcvr_unified to '${loaded:-nothing}', not $expected_dir" >&2
        exit 1
    fi
    echo "check-unified-package: shared consumer loads $loaded"
elif [[ "$platform" == "darwin" ]] && command -v otool >/dev/null 2>&1; then
    # With the DYLD_* overrides removed, an @rpath install name resolves only
    # through the binary's LC_RPATH entries, which must include the prefix.
    install_name="$(otool -L "$shared_exe" \
        | sed -n 's/^[[:space:]]*\([^[:space:]]*libopenxcvr_unified[^[:space:]]*\).*/\1/p' \
        | head -n 1)"
    case "$install_name" in
        @rpath/*)
            if ! otool -l "$shared_exe" | grep -A2 LC_RPATH | grep -qF "path $prefix/lib "; then
                echo "check-unified-package: shared consumer has no LC_RPATH for $prefix/lib" >&2
                exit 1
            fi
            ;;
        "$prefix"/lib/*) ;;
        *)
            echo "check-unified-package: shared consumer links '$install_name', outside $prefix" >&2
            exit 1
            ;;
    esac
    echo "check-unified-package: shared consumer links $install_name"
fi

if [[ ! -f "$fixture.a0h.bin" ]]; then
    echo "check-unified-package: fixture capture is missing: $fixture.a0h.bin" >&2
    exit 1
fi

if [[ "$link_only" -eq 1 ]]; then
    echo "check-unified-package: link-only mode (OPENXCVR_PACKAGE_CHECK_LINK_ONLY=1): both consumers compiled and linked; neither was run, so no identity was printed or compared"
    exit 0
fi

echo "check-unified-package: running the static consumer on $fixture"
"${clean_env[@]}" ${run_wrapper[@]+"${run_wrapper[@]}"} "$static_exe" "$fixture" | tee "$static_output_file"
echo "check-unified-package: running the shared consumer on $fixture"
if [[ "$platform" == "windows" ]]; then
    bin_dir="$prefix/bin"
    if command -v cygpath >/dev/null 2>&1; then
        # PATH is a POSIX list in Git Bash; a drive-letter colon would split it.
        bin_dir="$(cygpath -u "$bin_dir")"
    fi
    clean_env+=("PATH=$bin_dir:$PATH")
fi
"${clean_env[@]}" ${run_wrapper[@]+"${run_wrapper[@]}"} "$shared_exe" "$fixture" | tee "$shared_output_file"

static_output="$(cat "$static_output_file")"
shared_output="$(cat "$shared_output_file")"
for output in "$static_output" "$shared_output"; do
    if ! grep -q '^vendor_name=.' <<< "$output"; then
        echo "check-unified-package: a consumer printed no vendor name" >&2
        exit 1
    fi
    if ! grep -q '^part_number=.' <<< "$output"; then
        echo "check-unified-package: a consumer printed no part number" >&2
        exit 1
    fi
done
if [[ "$static_output" != "$shared_output" ]]; then
    echo "check-unified-package: static and shared identities differ" >&2
    echo "static: $static_output" >&2
    echo "shared: $shared_output" >&2
    exit 1
fi

echo "check-unified-package: static identity: $static_output"
echo "check-unified-package: shared identity: $shared_output"
echo "check-unified-package: passed (static and shared identities are identical)"
