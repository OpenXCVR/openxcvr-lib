#!/usr/bin/env python3
"""Regression checks: reject unsupported rich toolchains before any Cargo build."""
import os
from pathlib import Path
import shutil
import subprocess
import sys

args = sys.argv[1:]
unified_only = False
if args and args[0] == "--unified-only":
    unified_only = True
    args = args[1:]
cmake, source, build, compiler, *toolchain = args
root = Path(build) / ("unified-without-rich" if unified_only else "rich-configure-refusals")
if root.exists():
    shutil.rmtree(root)
root.mkdir()
(root / "tmp").mkdir()
env = dict(os.environ, TMPDIR=str(root / "tmp"))
if unified_only:
    configure = root / "configure"
    driver_args = []
    if toolchain:
        if any(arg.startswith("-") for arg in toolchain):
            driver_args = list(toolchain)
        else:
            (target,) = toolchain
            driver_args = ["-G", "Ninja", f"-DCMAKE_C_COMPILER_TARGET={target}"]
    result = subprocess.run(
        [cmake, "-S", source, "-B", str(configure), *driver_args,
         f"-DCMAKE_C_COMPILER={compiler}", "-DCMAKE_BUILD_TYPE=Release",
         "-DOPENXCVR_C_UNIFIED=ON", "-DOPENXCVR_C_RICH=OFF",
         "-DBUILD_TESTING=OFF"],
        env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    (root / "configure.log").write_text(result.stdout)
    if result.returncode != 0:
        raise SystemExit(f"unified-only configure failed:\n{result.stdout}")
    leaked = ["Rich bridge:", "OPENXCVR_C_RICH requires native GNU/Linux",
              "OPENXCVR_C_RICH C/Rust ABI mismatch", "application_records.h"]
    found = [text for text in leaked if text in result.stdout]
    if found:
        raise SystemExit(f"rich.cmake ran during unified-only configure: {found}")
    if (configure / "rich-exports.map").exists() or (configure / "openxcvr-c-rich.pc").exists():
        raise SystemExit("unified-only configure wrote rich export or pkg-config files")
    cache = (configure / "CMakeCache.txt").read_text()
    if "OPENXCVR_RICH_ABI_OK" in cache or "OPENXCVR_RICH_CALL_ABI_OK" in cache:
        raise SystemExit("unified-only configure ran rich.cmake ABI probes")
    if "OPENXCVR_C_UNIFIED:BOOL=ON" not in cache or "OPENXCVR_C_RICH:BOOL=OFF" not in cache:
        raise SystemExit("unified-only configure did not record the two options")
    if not list(configure.glob("unified-exports.*")):
        raise SystemExit("unified.cmake did not write an export list")
    print("Unified configure without rich: no Linux-only rich checks")
    raise SystemExit(0)
# A native compiler wrapper with a forced, disagreeing driver target keeps
# compiler discovery working without requiring a cross sysroot on the test host.
wrapper = root / "mismatched-cc"
wrapper.write_text(
    f"#!{sys.executable}\nimport os, sys\n"
    "if '-dumpmachine' in sys.argv:\n    print('unsupported-openxcvr-target')\n"
    f"else:\n    os.execv({compiler!r}, [{compiler!r}, *sys.argv[1:]])\n"
)
wrapper.chmod(0o755)
cases = (
    ("cross", ["-DCMAKE_SYSTEM_NAME=Linux"], "cross builds"),
    ("target", [f"-DCMAKE_C_COMPILER={wrapper}"], "C/Rust target mismatch"),
    ("abi", ["-DCMAKE_C_FLAGS=-fshort-enums"], "C/Rust ABI mismatch"),
    ("profile", ["-DCMAKE_BUILD_TYPE=Unsupported"], "unsupported CMAKE_BUILD_TYPE"),
)
for name, flags, diagnostic in cases:
    result = subprocess.run(
        [cmake, "-S", source, "-B", str(root / name),
         f"-DCMAKE_C_COMPILER={compiler}", "-DOPENXCVR_C_RICH=ON",
         "-DBUILD_TESTING=OFF", *flags],
        env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    (root / f"{name}.log").write_text(result.stdout)
    if result.returncode == 0 or diagnostic not in result.stdout:
        raise AssertionError(f"{name}: expected configure refusal '{diagnostic}'\n{result.stdout}")
    print(f"{name}: configure refused ({result.returncode}): {diagnostic}")
print(f"Rich configure refusals: {len(cases)}/{len(cases)} passed")
