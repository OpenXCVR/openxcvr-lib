#!/usr/bin/env python3
"""Compare declared and exported names in both directions, not a prefix filter."""
import re
import subprocess
import sys
from pathlib import Path

header, unified, rich, *cargo_cdylibs = sys.argv[1:]
expected = set(re.findall(r"^(?:int32_t|void) (openxcvr_unified_[a-z0-9_]+)\(", Path(header).read_text(), re.M))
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
    output = subprocess.check_output(["nm", "-D", "--defined-only", library], text=True)
    return {line.split()[-1] for line in output.splitlines()}


# The installed libraries export exactly their allowlists.
for library, names in [(unified, expected), (rich, rich_expected)]:
    actual = exports(library)
    assert actual == names, f"{library}: missing={names - actual}, extra={actual - names}"
    print(f"{Path(library).name}: exactly {len(names)} declared/allowlisted exports; no Rust internals")
# Cargo's cdylib is a build intermediate, never installed. rustc's own export
# list keeps Rust internals out but also exports the crate's no_mangle rich
# bridge functions; those are allowed there and nothing else is.
bridge = {name for name in rich_expected if name.startswith("openxcvr_rich_")}
for library in cargo_cdylibs:
    actual = exports(library)
    assert expected <= actual, f"{library}: missing={expected - actual}"
    assert actual <= expected | bridge, f"{library}: extra={actual - expected - bridge}"
    print(f"{Path(library).name}: all {len(expected)} declared exports plus only rich bridge functions")
