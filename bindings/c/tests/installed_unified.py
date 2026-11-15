#!/usr/bin/env python3
"""Installed unified consumer: real pkg-config, static archive, then shared only."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

build, source, compiler = sys.argv[1:]
source = Path(source).resolve()
with tempfile.TemporaryDirectory(prefix="installed-unified-", dir=build) as scratch:
    prefix = Path(scratch) / "prefix"
    subprocess.run(["cmake", "--install", build, "--prefix", str(prefix)], check=True)
    pc = prefix / "lib/pkgconfig/openxcvr-unified.pc"
    pc.write_text("\n".join(f"prefix={prefix}" if line.startswith("prefix=") else line
                            for line in pc.read_text().splitlines()) + "\n")
    env = dict(os.environ, PKG_CONFIG_LIBDIR=str(pc.parent))
    for key in ("PKG_CONFIG_PATH", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
        env.pop(key, None)
    assert subprocess.check_output(["pkg-config", "--variable=prefix", "openxcvr-unified"], text=True, env=env).strip() == str(prefix)
    assert (prefix / "include/openxcvr/unified.h").is_file()
    assert (prefix / "lib/libopenxcvr_unified.so.0").is_file()
    for shared in (False, True):
        cmd = ["pkg-config", "--cflags", "--libs", "openxcvr-unified"]
        if not shared:
            cmd.insert(1, "--static")
        flags = shlex.split(subprocess.check_output(cmd, text=True, env=env))
        if shared:
            (prefix / "lib/libopenxcvr_unified.a").unlink()
            assert not any(flag.endswith(".a") for flag in flags)
            flags.append(f"-Wl,-rpath,{prefix / 'lib'}")
        else:
            flags.remove("-lopenxcvr_unified")
            flags.insert(0, str(prefix / "lib/libopenxcvr_unified.a"))
        executable = Path(scratch) / ("dynamic" if shared else "static")
        subprocess.run([compiler, "-std=c99", "-Wall", "-Wextra", "-Werror", "-pedantic", "-UNDEBUG",
                        str(source / "tests/unified_identity.c"), "-o", str(executable), *flags], check=True, env=env)
        output = subprocess.check_output([str(executable), str(source.parent.parent)], env=env, text=True)
        error = json.loads(output.splitlines()[0])
        assert set(error) == {"kind", "message", "subject"}
        assert error["kind"] == "invalid_request" and error["message"] and error["subject"]
        print(output, end="")
print("Installed unified API: static and dynamic pkg-config consumers and parsed error shape passed")
