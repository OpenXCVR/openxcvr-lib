#!/usr/bin/env python3
"""Installed unified consumer: real pkg-config, static archive, then shared only."""
import json
import os
from pathlib import Path
import platform
import shlex
import subprocess
import sys
import tempfile

build, source, compiler, *rest = sys.argv[1:]
rich = bool(rest) and rest[0].lower() in {"on", "1", "true", "yes"}
source = Path(source).resolve()
build = Path(build)
system = platform.system()
if system == "Linux":
    static_rel = "lib/libopenxcvr_unified.a"
    shared_rel = "lib/libopenxcvr_unified.so.0"
elif system == "Darwin":
    static_rel = "lib/libopenxcvr_unified.a"
    # SOVERSION 0; either the versioned file or the unversioned symlink is enough.
    shared_rel = "lib/libopenxcvr_unified.dylib"
elif system == "Windows":
    static_rel = "lib/openxcvr_unified_static.lib"
    shared_rel = "bin/openxcvr_unified.dll"
else:
    raise SystemExit(f"unsupported platform {system}")
with tempfile.TemporaryDirectory(prefix="installed-unified-", dir=build) as scratch:
    prefix = Path(scratch) / ("prefix with spaces" if system == "Windows" else "prefix")
    subprocess.run(["cmake", "--install", str(build), "--prefix", str(prefix)], check=True)
    pc = prefix / "lib/pkgconfig/openxcvr-unified.pc"
    if system != "Windows":
        pc.write_text("\n".join(f"prefix={prefix}" if line.startswith("prefix=") else line
                                for line in pc.read_text().splitlines()) + "\n")
    env = dict(os.environ, PKG_CONFIG_LIBDIR=str(pc.parent))
    for key in ("PKG_CONFIG_PATH", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
        env.pop(key, None)
    pc_prefix = subprocess.check_output(["pkg-config", "--variable=prefix", "openxcvr-unified"], text=True, env=env).strip()
    if system == "Windows":
        (pc_prefix_path,) = shlex.split(pc_prefix)
        assert Path(pc_prefix_path).resolve() == prefix.resolve(), pc_prefix
        assert (prefix / "lib/openxcvr_unified.lib").is_file()
    else:
        assert pc_prefix == str(prefix), pc_prefix
    assert (prefix / "include/openxcvr/unified.h").is_file()
    assert (prefix / static_rel).is_file(), static_rel
    if system == "Darwin":
        assert ((prefix / shared_rel).is_file() or (prefix / "lib/libopenxcvr_unified.0.dylib").is_file())
    else:
        assert (prefix / shared_rel).is_file(), shared_rel
    if not rich:
        assert not (prefix / "include/openxcvr/application_records.h").exists()
        assert not (prefix / "lib/pkgconfig/openxcvr-c-rich.pc").exists()
        rich_binaries = [path for path in prefix.rglob("*openxcvr_c_rich*") if path.is_file() or path.is_symlink()]
        assert not rich_binaries, f"unified-only install contains rich binaries: {rich_binaries}"
        assert not (build / "rich-exports.map").exists()
        assert not (build / "openxcvr-c-rich.pc").exists()
        cache = (build / "CMakeCache.txt").read_text()
        assert "OPENXCVR_RICH_ABI_OK" not in cache and "OPENXCVR_RICH_CALL_ABI_OK" not in cache
    for shared in (False, True):
        cmd = ["pkg-config", "--cflags", "--libs", "openxcvr-unified"]
        if not shared:
            cmd.insert(1, "--static")
        flags = shlex.split(subprocess.check_output(cmd, text=True, env=env))
        if shared:
            (prefix / static_rel).unlink()
            assert not any(flag.endswith(".a") or flag.endswith(".lib") for flag in flags)
            if system == "Windows":
                flags.append("-lkernel32")
                env["PATH"] = str(prefix / "bin") + os.pathsep + env.get("PATH", "")
            else:
                flags.append(f"-Wl,-rpath,{prefix / 'lib'}")
        else:
            flags.remove("-lopenxcvr_unified")
            flags.insert(0, str(prefix / static_rel))
        executable = Path(scratch) / ("dynamic" if shared else "static")
        driver_flags = []
        if system == "Windows":
            (target,) = rest[1:]
            executable = executable.with_suffix(".exe")
            # Match CMake's GNU-style Clang link and use the same dynamic CRT
            # as rustc. Suppress the driver's implicit static CRT default.
            driver_flags = [f"--target={target}", "-fuse-ld=lld-link", "-nostdlib",
                            "-fms-runtime-lib=dll", "-D_CRT_SECURE_NO_WARNINGS"]
        subprocess.run([compiler, *driver_flags, "-std=c99", "-Wall", "-Wextra", "-Werror", "-pedantic", "-UNDEBUG",
                        str(source / "tests/unified_identity.c"), "-o", str(executable), *flags], check=True, env=env)
        output = subprocess.check_output([str(executable), str(source.parent.parent)], env=env, text=True)
        error = json.loads(output.splitlines()[0])
        assert set(error) == {"kind", "message", "subject"}
        assert error["kind"] == "invalid_request" and error["message"] and error["subject"]
        print(output, end="")
print("Installed unified API: static and dynamic pkg-config consumers and parsed error shape passed")
