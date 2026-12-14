#!/usr/bin/env python3
"""Compare declared and exported names in both directions, not a prefix filter."""
import re
import subprocess
import sys
from pathlib import Path

header, unified, *libraries = sys.argv[1:]
expected = set(re.findall(r"^(?:int32_t|uint32_t|void) (openxcvr_unified_[a-z0-9_]+)\(", Path(header).read_text(), re.M))
assert expected
step_exports = {"begin_open", "begin_read_area", "begin_get_value", "begin_check_support",
                "begin_list_capabilities", "step_next", "step_supply", "step_supply_failure",
                "finish_open", "finish_json", "step_free"}
assert {"openxcvr_unified_" + name for name in step_exports} <= expected
rich_expected = {
    "openxcvr_application_records", "openxcvr_application_records_free",
    "openxcvr_application_records_footprint", "openxcvr_application_records_footprint_free",
    "openxcvr_application_records_from_ranges",
    "openxcvr_rich_application_records_impl", "openxcvr_rich_application_records_free_impl",
    "openxcvr_rich_application_records_footprint_impl", "openxcvr_rich_application_records_footprint_free_impl",
    "openxcvr_rich_application_records_from_ranges_impl",
}


def exports(library):
    # Linux nm is the verified path. macOS and Windows are accepted by the
    # build rules and listed here so the same test can run there; this host
    # does not execute those branches.
    if sys.platform == "darwin":
        output = subprocess.check_output(["nm", "-gU", library], text=True)
        names = set()
        for line in output.splitlines():
            parts = line.split()
            if len(parts) >= 3 and parts[-2] in {"T", "D", "B", "S", "C"}:
                name = parts[-1][1:] if parts[-1].startswith("_") else parts[-1]
                names.add(name)
        return names
    if sys.platform == "win32":
        output = subprocess.check_output(["llvm-readobj", "--coff-exports", library], text=True)
        # Retain an empty name in the set if an ordinal-only export exists.
        return set(re.findall(r"^[ \t]+Name:[ \t]*(.*)$", output, re.M))
    output = subprocess.check_output(["nm", "-D", "--defined-only", library], text=True)
    return {line.split()[-1] for line in output.splitlines()}


def is_rich(library):
    return "openxcvr_c_rich" in Path(library).name


# The installed shared library exports exactly the header. A rich shared
# library, when this build has one, exports exactly its allowlist. Cargo's
# cdylib is a build intermediate, never installed.
actual = exports(unified)
assert actual == expected, f"{unified}: missing={expected - actual}, extra={actual - expected}"
print(f"{Path(unified).name}: exactly {len(expected)} declared/allowlisted exports; no Rust internals")
bridge = {name for name in rich_expected if name.startswith("openxcvr_rich_")}
for library in libraries:
    actual = exports(library)
    if is_rich(library):
        assert actual == rich_expected, f"{library}: missing={rich_expected - actual}, extra={actual - rich_expected}"
        print(f"{Path(library).name}: exactly {len(rich_expected)} allowlisted exports; no Rust internals")
        continue
    assert expected <= actual, f"{library}: missing={expected - actual}"
    assert actual <= expected | bridge, f"{library}: extra={actual - expected - bridge}"
    print(f"{Path(library).name}: all {len(expected)} declared exports plus only rich bridge functions")
