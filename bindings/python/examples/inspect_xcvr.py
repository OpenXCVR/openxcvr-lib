"""Print one capture's identity and the concepts that module supports.

The only argument is a capture path or stem. Open is strict. Identity is the
public area object (absent members stay absent). Supported names come from one
capabilities call.

Build the native library, then run in-tree with PYTHONPATH (no install required):

    cargo build -p openxcvr-unified --release
    PYTHONPATH=bindings/python \\
    OPENXCVR_UNIFIED_LIBRARY=target/release/libopenxcvr_unified.so \\
    python3 bindings/python/examples/inspect_xcvr.py <capture-path-or-stem>
"""

from __future__ import annotations

import json
import sys

from openxcvr import unified


def fail(message: str, code: int = 1) -> None:
    print(message, file=sys.stderr)
    raise SystemExit(code)


def main() -> None:
    if len(sys.argv) != 2:
        fail("usage: inspect_xcvr.py <capture-path>", 2)
    try:
        with unified.open_path(sys.argv[1]) as module:
            identity = module.identity().to_json()
            supported = [
                item.concept
                for item in module.capabilities().capabilities
                if item.supported
            ]
    except unified.XcvrError as error:
        fail(error.message)
    except unified.LibraryNotFoundError as error:
        fail(str(error))
    print(
        json.dumps(
            {"identity": identity, "supported": supported},
            ensure_ascii=False,
            separators=(",", ":"),
        )
    )


if __name__ == "__main__":
    main()
