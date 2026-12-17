#!/usr/bin/env python3
"""Compatibility entry point for openxcvr-codegen validate."""

import os
import subprocess
import sys
from pathlib import Path


def main() -> int:
    root = "schemas"
    flags = []
    roots = []
    for arg in sys.argv[1:]:
        (flags if arg.startswith("-") else roots).append(arg)
    usage = "usage: validate-schemas.py [schema_root] [flags]"
    if len(roots) > 1:
        print(usage, file=sys.stderr)
        return 2
    if "--help" in flags or "-h" in flags:
        print(f"{usage}\n\nschema_root defaults to schemas. Validation flags:\n", flush=True)
    if roots:
        root = roots[0]
    manifest = Path(__file__).resolve().parents[1] / "Cargo.toml"
    codegen_bin = os.environ.get("OPENXCVR_CODEGEN_BIN")
    if codegen_bin:
        cmd = [codegen_bin, "validate", f"--schemas={root}", *flags]
    else:
        cmd = [
            "cargo", "run", "-q", "--manifest-path", str(manifest),
            "-p", "openxcvr-codegen", "--", "validate", f"--schemas={root}", *flags,
        ]
    try:
        return subprocess.call(
            cmd,
            env=dict(os.environ, OPENXCVR_SCHEMA_PYTHON=sys.executable),
        )
    except OSError as error:
        print(f"validate-schemas.py: cannot run validator: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
