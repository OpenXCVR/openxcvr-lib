#!/usr/bin/env python3
"""Generate/verify the typed, synthetic C parity fixtures and their JSON manifest.

This is a projection for test carriers, not a replacement for the structural
checker (coverage, citations and inventory ownership), and not a parity run.
The generated layout is internal test data, not a runtime ABI.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys

_SPEC = importlib.util.spec_from_file_location(
    "parity_checker_for_codegen", Path(__file__).with_name("check-parity-fixtures.py"))
_checker = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(_checker)

KINDS = _checker.KINDS
DEFAULT_DIR = Path(__file__).resolve().parents[2] / "openxcvr" / "lib" / "tests" / "fixtures" / "parity"
INPUT_NAMES = sorted([f"{kind}.yaml" for kind in KINDS] + ["_shape.yaml", "differences.yaml", "donor_inventory.yaml"])
DISPOSITIONS = ("executable", "source_only", "none")

# Explicit layouts, independent of which cases are in the input. A field is
# name:type; ? marks presence separately from the zero value, [] a counted
# ordered list. 'empty' is a count for effects that must be absent (no invented
# element format). Unknown keys and out-of-range values fail rather than drop
# evidence or rely on C's implicit conversions.
RECORDS = {
    "selection": "address:u8 bank:u8 page:u8",
    "range": "address:u8 bank:u8 page:u8 offset:u16 length:u16",
    "range_len": "address:u8 bank:u8 page:u8 offset:u16 len:u16",
    "bit_effect": "bit:u8 effect:str",
    "footprint_byte": "offset:u16 bits:bit_effect[]",
    "effect": "op:str requester:str footprint:footprint_byte[]",
    "readiness_inputs": "revision_byte:u8 byte3?:u8 identifier?:u8 deadline_ms?:u32 poll_interval_ms?:u32",
    "readiness_anchors": "start_ms:u32 now_ms:u32",
    "readiness_sample": "seq:u32 at_ms:u32 result:str byte3:u8 state:str",
    "readiness_expected": "type:str module_state?:str outcome?:str writes?:empty last_observed?:str",
    "readiness_donor": "probe_ret?:errno ret?:errno writes?:empty fault_code?:u8",
    "snapshot_inputs": "range?:range ranges?:range[] start_epoch?:u32 end_epoch?:u32 boundary?:str"
                       " parent_health?:str requester?:str",
    "snapshot_sample": "seq:u32 epoch?:u32 bytes?:u8[] result?:str",
    "snapshot_read": "address:u8 bank:u8 page:u8 offset:u16 length:u16 effect:str",
    "snapshot_provenance": "module:u32 epoch:u32 source:str requester:str bytes:u8[]",
    "snapshot_expected": "type:str refusal?:str publication?:str retained_provenance?:snapshot_provenance"
                         " replay?:bool reads?:snapshot_read[] cross_observation_reuse?:bool",
    "snapshot_donor": "ret?:errno published?:bool refresh_succeeded?:bool pending_tx_fault_mask?:u8"
                      " live_vectors?:u32 reads?:u32",
    "alarm_flag": "supplied:bool value?:bool",
    "thermal_inputs": "high_alarm_flag:alarm_flag latched:bool flag_byte?:u8",
    "thermal_expected": "type:str verdict:str decided_by:str kmod_action:str pre_alarm:bool library_writes:empty",
    "thermal_donor": "action?:str overtemp?:bool",
    "thermal_thresholds": "alarm:s16 warning:s16",
    "thermal_runtime_inputs": "high_alarm_flag:alarm_flag latched:bool release_authorized?:bool temperature?:s16"
                              " thresholds?:thermal_thresholds threshold_bytes?:u8[]",
    "thermal_generation": "module:u32 attempt:u32",
    "thermal_prior": "pending:str committed:bool",
    "thermal_result": "seq:u32 action:str outcome:str module?:u32 attempt?:u32",
    "thermal_runtime_expected": "type:str latched?:bool monitoring_eligible?:bool library_writes:empty"
                                " verdict?:str decided_by?:str kmod_action?:str pre_alarm?:bool",
    "thermal_runtime_donor": "latched?:bool power_up_queued?:bool thresholds_present?:bool"
                             " high_alarm_c?:s16 high_warning_c?:s16",
    "cache_inputs": "range?:range identifier?:u8 bytes?:u8[] confirmed_selection?:bool event?:str"
                    " capacity?:u32 cached_bytes?:u8[] target?:selection",
    "cache_generation": "module:u32 epoch:u32 identity?:u32 attempt?:u32",
    "cache_anchors": "now_ms:u32 settle_until_ms:u32",
    "cache_prior": "capacity?:u32 identity_generation?:u32 writer_active?:bool resize_active?:bool"
                   " invalidated_ms?:u32 previous_pin?:bool inflight?:bool previous_operation?:u32"
                   " epoch?:u32 valid_from?:u16 valid_len?:u16 known?:bool selection?:selection",
    "selector_result": "seq:u32 result:str bytes?:u8[]",
    "selector_write": "offset:u16 value:u8",
    "selector_readback": "purpose:str offset:u16 length:u16",
    "selector_state": "known:bool selection?:selection",
    "cache_expected": "type:str decision?:str selector_writes?:selector_write[] readbacks?:selector_readback[]"
                      " paged_data_permitted?:bool cache_fill?:bool result?:str state?:selector_state",
    "cache_donor": "pinned?:bool old_pin_invalidated?:bool owner?:bool first_op?:u32 hit?:bool ret?:errno"
                   " selector_writes?:selector_write[] readbacks?:selector_readback[] same_page?:bool",
    "operation_bits": "low_pwr_request_sw:u8 low_pwr_allow_hw:u8 software_reset:u8",
    "operation_lease": "generation:u32 epoch:u32 expires_at_ms:u32",
    "operation_lease_prior": "generation:u32 epoch:u32",
    "operation_facts": "entitled:bool rights_known:bool",
    "operation_limits": "max_transfer_len:u16 split_at_half:bool",
    "operation_policy": "backstop_ms?:u32 idempotent?:bool max_retries?:u32 poll_interval_ms?:u32",
    "operation_walk": "captured_epoch:u32 captured_generation:u32",
    "operation_inputs": "operation:str attempt?:u32 bits?:operation_bits committed_generation?:u32 current_byte?:u8"
                        " event?:str facts?:operation_facts force_generation?:u32 force_lowpwr?:bool"
                        " lease?:operation_lease limits?:operation_limits live_generation?:u32 module_state?:str"
                        " outcome?:str policy?:operation_policy range?:range_len request?:str walk?:operation_walk",
    "operation_generation": "module:u32 power?:u32 reset?:u32",
    "operation_prior": "attempt?:u32 driver?:str force?:str lease?:operation_lease_prior power?:str",
    "operation_result": "seq:u32 outcome:str step:str",
    "operation_anchors": "now_ms:u32 expires_at_ms?:u32",
    "operation_expected": "type:str actions?:str[] clear_force?:bool committed_generation?:u32 preserved_mask?:u8"
                          " refusal?:str reset_generation?:u32 state?:str terminal?:bool written_byte?:u8",
    "operation_donor": "backstop_ms?:u32 clear_force?:bool combined_ok?:bool committed_gen?:u32 decoded_state?:str"
                       " expired?:bool poll_ms?:u32 preserved_mask?:u8 ret?:errno retried?:bool rolled_back?:bool"
                       " stale_generation?:bool walk_retired?:bool written?:u8",
    "classifier_probe": "family:str status:str",
    "classifier_inputs": "address:u8 bank:u8 page:u8 offset:u16 length:u16 age_ms?:u32 donor_dom_ttl_ms?:u32"
                         " probe_results?:classifier_probe[]",
    "classifier_expected": "type:str aggregate:str change_source:str constituent_effects:str[]"
                           " cross_observation_reuse?:bool",
    "classifier_donor": "coarse_class:str age_ms?:u32 bound_class?:str configured_ttl_ms?:u32 within_ttl?:bool",
    "module_epoch": "module:u32 epoch:u32",
    "now_anchor": "now_ms:u32",
    "lifecycle_sample": "status:str present?:bool provider_ret?:errno read_result?:str",
    "lifecycle_fault": "namespace:str reason:str severity:u8",
    "lifecycle_inputs": "absent_cap_ms?:u32 absent_debounce?:u32 base_ms?:u32 bound_family?:str busy?:bool"
                        " ceiling_ms?:u32 consecutive_absent?:u32 edge?:str fault?:lifecycle_fault guard_window_ms?:u32"
                        " identifier?:u8 last_write_ms?:u32 observed_stable?:bool policy?:str present_debounce?:u32"
                        " sample?:lifecycle_sample",
    "lifecycle_debounce": "absent:u32 present:u32",
    "lifecycle_reclassify": "attempts:u32 cycles:u32 stable:u32",
    "lifecycle_prior": "state:str debounce?:lifecycle_debounce reclassify?:lifecycle_reclassify",
    "lifecycle_guard": "active:bool",
    "lifecycle_expected": "type:str state:str actions:str[] debounce?:lifecycle_debounce next_interval_ms?:u32"
                          " status_flags?:str[] write_guard?:lifecycle_guard",
    "lifecycle_donor": "absent_count?:u32 action?:str cache_epoch?:u32 force_lowpwr?:bool guard_active?:bool"
                       " inserted?:bool interval_ms?:u32 present?:bool present_count?:u32 reclassified?:bool"
                       " ret?:errno status?:str unbound_flag?:bool",
    "sched_gates": "force_different:bool force_normal:bool",
    "sched_probe": "operation:str state:str waiters:u32",
    "sched_queue_item": "id:str priority:str sequence:u32 affinity?:bool",
    "sched_request": "operation:str deadline_ms?:u32 epoch?:u32 generation?:u32 priority?:str",
    "sched_running": "operation:str remaining_segments:u32 yield_eligible:bool",
    "sched_selector": "confirmed_selection:selection epoch:u32 generation:u32",
    "sched_inputs": "active?:bool deadline_expired?:bool event?:str gate?:str gates?:sched_gates live_token?:u32"
                    " operation?:str parent_health?:str probe?:sched_probe queue?:sched_queue_item[] queue_len?:u32"
                    " request?:sched_request running?:sched_running selector_knowledge?:sched_selector"
                    " waiters?:sched_queue_item[]",
    "sched_generation": "token:u32",
    "sched_cdb": "state:str command?:u16 finishers?:u32",
    "sched_exclusive": "holder:str token:u32",
    "sched_governor": "state:str settle_until_ms:u32",
    "sched_health": "state:str consecutive_failures:u32",
    "sched_prior": "cdb?:sched_cdb exclusive?:sched_exclusive governor?:sched_governor health?:sched_health"
                   " high_priority_streak?:u32 page_affinity_streak?:u32 vector_in_flight?:bool",
    "sched_result": "seq:u32 finisher:str outcome:str",
    "sched_anchors": "now_ms:u32 deadline_ms?:u32",
    "sched_expected": "type:str decision?:str refusal?:str selected?:str",
    "sched_donor": "admitted?:bool advanced?:bool decision?:str deferred?:bool deferred_polls?:u32"
                   " duplicate_finishes?:u32 finished_once?:bool gate?:str gate_tripped?:bool popped?:str removed?:bool"
                   " ret?:errno session_ended?:bool terminated?:bool token_mismatch?:bool yielded?:str",
}

ADAPTERS = {
    "cmis_module_walk_to_ready": (("module_state", "readiness"),
                                  "inputs:readiness_inputs time_anchors?:readiness_anchors"
                                  " supplied_results?:readiness_sample[] expected:readiness_expected"
                                  " donor_result:readiness_donor"),
    "cmis_snapshot_latches": (("dynamic_data",), "inputs:snapshot_inputs generation:module_epoch"
                             " supplied_results?:snapshot_sample[] expected:snapshot_expected donor_result:snapshot_donor"),
    "cmis_thermal_decide": (("thermal",), "inputs:thermal_inputs expected:thermal_expected donor_result:thermal_donor"),
    "cmis_thermal_runtime": (("thermal",), "inputs:thermal_runtime_inputs generation?:thermal_generation"
                             " prior_state?:thermal_prior supplied_results?:thermal_result[]"
                             " expected:thermal_runtime_expected donor_result:thermal_runtime_donor"),
    "xcvr_cache_decisions": (("dynamic_data", "selector"), "inputs:cache_inputs generation:cache_generation"
                             " time_anchors?:cache_anchors prior_state:cache_prior supplied_results?:selector_result[]"
                             " expected:cache_expected donor_result:cache_donor"),
    "xcvr_operation_plans": (("operations",), "inputs:operation_inputs generation:operation_generation"
                              " prior_state?:operation_prior supplied_results?:operation_result[]"
                              " time_anchors?:operation_anchors planned_effects:effect[]"
                              " expected:operation_expected donor_result:operation_donor"),
    "xcvr_page_class_of": (("classifier",), "inputs:classifier_inputs physical_footprint:footprint_byte[]"
                           " expected:classifier_expected donor_result:classifier_donor"),
    "xcvr_probe_lifecycle": (("lifecycle",), "inputs:lifecycle_inputs prior_state:lifecycle_prior generation:module_epoch"
                             " time_anchors:now_anchor expected:lifecycle_expected donor_result:lifecycle_donor"),
    "xcvr_sched_decisions": (("scheduling",), "inputs:sched_inputs prior_state:sched_prior generation?:sched_generation"
                             " supplied_results?:sched_result[] time_anchors?:sched_anchors"
                             " expected:sched_expected donor_result:sched_donor"),
}

CASE_METADATA = "id:str kind:str category:str family:str revision:str routine:str notes?:str differences:str[]"
CITATION_FIELDS = {"citation", "host_policy"}  # not execution data; covered by the raw file digests
INTEGER_TYPES = {"u8": (0, 255), "u16": (0, 65535), "u32": (0, 2**32 - 1),
                 "s16": (-2**15, 2**15 - 1), "s32": (-2**31, 2**31 - 1)}
ERRNO_CONSTANTS = {"-EACCES", "-EAGAIN", "-EINVAL", "-EIO"}
COMMIT = re.compile(r"(?:[0-9a-fA-F]{4,64}|unknown)\Z")


class GenerationError(Exception):
    """Input cannot be represented or vendored bytes are stale."""


def fields(layout):
    for field in sorted(layout.split()):
        name, type_name = field.split(":")
        yield name.rstrip("?"), type_name.removesuffix("[]"), name.endswith("?"), type_name.endswith("[]")


def c_type(type_name):
    if type_name in RECORDS:
        return f"struct lib_parity_{type_name}"
    if type_name in INTEGER_TYPES:
        return f"lib_parity_{type_name}"
    return {"bool": "bool", "str": "const char *", "errno": "lib_parity_s32"}[type_name]


def const_type(type_name):
    # A string list points at immutable pointers to immutable chars.
    return "const char *const" if type_name == "str" else f"const {c_type(type_name)}"


def c_string(value, where):
    if not isinstance(value, str) or "\0" in value:
        raise GenerationError(f"{where}: expected a string without NUL")
    # ASCII source, UTF-8 data. Fixed three-digit octal escapes cannot swallow
    # the following byte; escaping '?' also prevents C99 trigraph substitution.
    body = "".join(chr(b) if 32 <= b <= 126 and b not in b'"\\?' else f"\\{b:03o}"
                   for b in value.encode("utf-8"))
    return f'"{body}"'


def mapping(value, where):
    if not isinstance(value, dict) or not all(isinstance(key, str) for key in value):
        raise GenerationError(f"{where}: expected a string-keyed mapping")
    return value


def sequence(value, where):
    if not isinstance(value, list):
        raise GenerationError(f"{where}: expected a list")
    return value


def nonempty_string(value, where):
    if not isinstance(value, str) or not value.strip() or "\0" in value:
        raise GenerationError(f"{where}: expected a nonempty string without NUL")
    return value


def value_initializer(type_name, value, where, depth):
    if type_name in RECORDS:
        return record_initializer(RECORDS[type_name], value, where, depth)
    if type_name == "str":
        return c_string(value, where)
    if type_name == "bool":
        if type(value) is not bool:
            raise GenerationError(f"{where}: expected a boolean")
        return "true" if value else "false"
    if type_name == "errno":
        if isinstance(value, str) and value in ERRNO_CONSTANTS:
            return value
        type_name = "s32"
    low, high = INTEGER_TYPES[type_name]
    if type(value) is not int or not low <= value <= high:
        raise GenerationError(f"{where}: expected {type_name} integer in [{low}, {high}]")
    return str(value)


def record_initializer(layout, value, where, depth):
    value = mapping(value, where)
    ordered = list(fields(layout))
    unknown = sorted(value.keys() - {name for name, *_ in ordered})
    if unknown:
        raise GenerationError(f"{where}: no C field for {', '.join(unknown)}")
    indent = "\t" * (depth + 1)
    lines = []
    for name, type_name, optional, is_list in ordered:
        path = f"{where}.{name}"
        if name not in value:
            if optional:
                continue
            raise GenerationError(f"{path}: required field missing")
        item = value[name]
        if optional:
            lines.append(f"{indent}.has_{name} = true,")
        if type_name == "empty" or is_list:
            items = sequence(item, path)
            if type_name == "empty" and items:
                raise GenerationError(f"{path}: expected an empty list; no nonempty C layout defined")
            lines.append(f"{indent}.{name}_count = {len(items)},")
            if items:
                lines.append(f"{indent}.{name} = ({const_type(type_name)}[]) {{")
                for i, element in enumerate(items):
                    val = value_initializer(type_name, element, f"{path}[{i}]", depth + 2)
                    lines.append(f"{indent}\t{val},")
                lines.append(f"{indent}}},")
        else:
            lines.append(f"{indent}.{name} = {value_initializer(type_name, item, path, depth + 1)},")
    return "{\n" + "\n".join(lines) + "\n" + "\t" * depth + "}" if lines else "{ 0 }"


def struct_declarations():
    declarations = []
    emitted = set()

    def declare(name, layout):
        if name in emitted:
            return
        members = []
        for field, type_name, optional, is_list in fields(layout):
            if type_name in RECORDS:
                declare(type_name, RECORDS[type_name])
            if optional:
                members.append(f"\tbool has_{field};")
            if is_list or type_name == "empty":
                members.append(f"\tsize_t {field}_count;")
            if is_list:
                members.append(f"\t{const_type(type_name)} *{field};")
            elif type_name != "empty":
                separator = "" if type_name == "str" else " "
                members.append(f"\t{c_type(type_name)}{separator}{field};")
        declarations.extend([f"struct lib_parity_{name} {{", *members, "};", ""])
        emitted.add(name)

    for adapter, (_, layout) in sorted(ADAPTERS.items()):
        declare(adapter, f"{CASE_METADATA} {layout}")
    return declarations


def read_yaml(raw, name):
    if _checker.yaml is None:
        raise GenerationError("PyYAML is required")
    try:
        return _checker.yaml.load(raw[name], Loader=_checker._UniqueKeyLoader)
    except (_checker.yaml.YAMLError, TypeError) as error:
        raise GenerationError(f"{name}: unreadable YAML: {error}") from error


def difference_links(raw):
    doc = mapping(read_yaml(raw, "differences.yaml"), "differences.yaml")
    links = set()
    seen = set()
    for entry in sequence(doc.get("differences"), "differences.yaml:differences"):
        entry = mapping(entry, "difference entry")
        diff = nonempty_string(entry.get("id"), "difference id")
        if diff in seen:
            raise GenerationError(f"duplicate difference id {diff!r}")
        seen.add(diff)
        for case_id in sequence(entry.get("cases"), f"difference {diff}: cases"):
            link = (diff, nonempty_string(case_id, f"difference {diff}: case id"))
            if link in links:
                raise GenerationError(f"duplicate difference link {link!r}")
            links.add(link)
    return links


def load_cases(raw):
    links = difference_links(raw)
    cited = set()
    seen = set()
    per_kind = {}
    executable = {adapter: {} for adapter in ADAPTERS}
    non_executable = []
    for kind in sorted(KINDS):
        name = f"{kind}.yaml"
        doc = mapping(read_yaml(raw, name), name)
        if (doc.get("schema") != "openxcvr.parity.fixtures.v1" or doc.get("kind") != kind
                or doc.get("synthetic") is not True):
            raise GenerationError(f"{name}: expected synthetic parity v1 fixtures for {kind}")
        cases = sequence(doc.get("cases"), f"{name}:cases")
        if not cases:
            raise GenerationError(f"{name}: no cases")
        per_kind[kind] = {disposition: [] for disposition in DISPOSITIONS}
        for item in cases:
            case = mapping(item, name)
            case_id = nonempty_string(case.get("id"), f"{name}:id")
            where = f"{name}:{case_id}"
            if case_id in seen:
                raise GenerationError(f"{where}: duplicate case id")
            seen.add(case_id)
            differences = sequence(case.get("differences", []), f"{where}.differences")
            for diff in differences:
                link = (nonempty_string(diff, f"{where}.differences"), case_id)
                if link not in links:
                    raise GenerationError(f"{where}: unlisted difference link {diff!r}")
                if link in cited:
                    raise GenerationError(f"{where}: duplicate difference link {diff!r}")
                cited.add(link)
            donor = mapping(case.get("donor"), f"{where}.donor")
            disposition = donor.get("disposition")
            if disposition not in DISPOSITIONS:
                raise GenerationError(f"{where}: unknown donor disposition {disposition!r}")
            adapter = case.get("kmod_function")
            if not isinstance(adapter, str) or (adapter not in ADAPTERS and adapter != "none"):
                raise GenerationError(f"{where}: unknown kmod_function {adapter!r}")
            per_kind[kind][disposition].append(case_id)
            if disposition != "executable":
                if adapter != "none":
                    raise GenerationError(f"{where}: non-executable case must use kmod_function 'none'")
                reason = nonempty_string(donor.get("reason"), f"{where}.donor.reason")
                non_executable.append(dict(id=case_id, kind=kind, disposition=disposition, reason=reason))
                continue
            if adapter == "none" or kind not in ADAPTERS[adapter][0]:
                raise GenerationError(f"{where}: kmod_function {adapter!r} cannot execute kind {kind}")
            result = mapping(donor.get("result"), f"{where}.donor.result")
            if not result:
                raise GenerationError(f"{where}.donor.result: expected a recorded result")
            if reserved := sorted(case.keys() & {"kind", "donor_result"}):
                raise GenerationError(f"{where}: reserved generated fields {reserved}")
            values = {key: value for key, value in case.items()
                      if key not in CITATION_FIELDS | {"donor", "kmod_function"}}
            values.update(kind=kind, differences=sorted(differences), donor_result=result)
            layout = f"{CASE_METADATA} {ADAPTERS[adapter][1]}"
            executable[adapter][case_id] = record_initializer(layout, values, where, 1)
    if uncited := sorted(links - cited):
        raise GenerationError(f"differences.yaml: links not cited by cases: {uncited}")
    return executable, per_kind, sorted(non_executable, key=lambda case: case["id"])


def case_summary(ids):
    return {"count": len(ids), "ids": sorted(ids)}


def render_header(manifest, executable):
    commit = manifest["source_commit"]
    lines = [
        "/* SPDX-License-Identifier: MIT OR GPL-2.0-only */",
        f"/* Generated by gen-parity-header.py from fixture commit {commit}; do not edit. */",
        "/* Synthetic test data: expected is the independent oracle; donor_result is the recorded donor value.",
        " * has_* distinguishes absent fields from zero/false/empty; execution lists preserve input order.",
        " * Count-only write lists must be empty. Adapters with zero cases have macros but no array.",
        " */",
        "#ifndef OPENXCVR_LIB_PARITY_FIXTURES_H", "#define OPENXCVR_LIB_PARITY_FIXTURES_H", "",
        "#ifdef __KERNEL__", "#include <linux/stddef.h>", "#include <linux/types.h>", "#include <linux/errno.h>",
    ]
    for kernel_type in INTEGER_TYPES:
        lines.append(f"typedef {kernel_type} lib_parity_{kernel_type};")
    lines.extend(["#else", "#include <stdint.h>", "#include <stdbool.h>", "#include <stddef.h>", "#include <errno.h>"])
    for kernel_type in INTEGER_TYPES:
        user_type = ("uint" if kernel_type.startswith("u") else "int") + kernel_type[1:] + "_t"
        lines.append(f"typedef {user_type} lib_parity_{kernel_type};")
    lines.extend(["#endif", "", f'#define LIB_PARITY_SOURCE_COMMIT "{commit}"'])
    for filename, digest in sorted(manifest["sha256"].items()):
        stem = Path(filename).stem.lstrip("_").upper()
        lines.append(f'#define LIB_PARITY_SHA256_{stem} "{digest}"')
    for adapter, summary in sorted(manifest["per_adapter"].items()):
        macro = f"LIB_PARITY_{adapter.upper()}"
        lines.append(f'#define {macro}_COUNT {summary["count"]}')
        ids = [c_string(case_id, adapter) for case_id in summary["ids"]]
        # A comma-separated initializer list for callers that need all IDs.
        lines.append(f'#define {macro}_IDS' + (" \\\n\t" + ", \\\n\t".join(ids) if ids else ""))
    lines.append("")
    lines.extend(struct_declarations())
    for adapter, cases in sorted(executable.items()):
        if cases:
            lines.append(f"static const struct lib_parity_{adapter} lib_parity_{adapter}_cases[] = {{")
            lines.extend(f"\t{initializer}," for _, initializer in sorted(cases.items()))
            lines.extend(["};", ""])
    lines.extend(["#endif /* OPENXCVR_LIB_PARITY_FIXTURES_H */", ""])
    return "\n".join(lines).encode("ascii")


def generate(directory: Path, source_commit: str) -> tuple[bytes, bytes]:
    if not COMMIT.fullmatch(source_commit):
        raise GenerationError("--source-commit must be a hexadecimal git object name or 'unknown'")
    # Read once so the digests describe the bytes actually consumed, including
    # comments/whitespace and metadata checked separately by the structural tool.
    raw = {name: (directory / name).read_bytes() for name in INPUT_NAMES}
    executable, per_kind, non_executable = load_cases(raw)
    manifest = {
        "source_commit": source_commit,
        "sha256": {name: hashlib.sha256(data).hexdigest() for name, data in raw.items()},
        "per_adapter": {adapter: case_summary(cases) for adapter, cases in executable.items()},
        "per_kind": {kind: {disp: case_summary(ids) for disp, ids in dispositions.items()}
                     for kind, dispositions in per_kind.items()},
        "non_executable_cases": non_executable,
    }
    return render_header(manifest, executable), (json.dumps(manifest, indent=2, sort_keys=True) + "\n").encode("ascii")


def git_head(directory: Path) -> str:
    try:
        result = subprocess.run(["git", "-C", str(directory), "rev-parse", "--verify", "HEAD"],
                                check=True, capture_output=True, text=True)
    except (OSError, subprocess.CalledProcessError):
        return "unknown"
    return result.stdout.strip()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dir", type=Path, default=os.environ.get("OPENXCVR_PARITY_FIXTURES") or DEFAULT_DIR,
                        help="fixture directory (default: OPENXCVR_PARITY_FIXTURES or the sibling coordinator)")
    parser.add_argument("--out", type=Path, help="output C header")
    parser.add_argument("--manifest-out", type=Path, help="output JSON manifest")
    parser.add_argument("--source-commit", help="fixture source SHA (default: fixture repository HEAD or unknown)")
    parser.add_argument("--verify-vendored", type=Path, metavar="HEADER_PATH", help="check without writing outputs")
    parser.add_argument("--manifest", type=Path, help="manifest to verify (default: HEADER_PATH with .manifest.json suffix)")
    args = parser.parse_args(argv)
    if args.verify_vendored is not None:
        if args.out is not None or args.manifest_out is not None:
            parser.error("--verify-vendored cannot be combined with --out or --manifest-out")
    elif args.out is None or args.manifest_out is None or args.manifest is not None:
        parser.error("generation requires --out and --manifest-out; --manifest is for verification only")
    try:
        commit = args.source_commit if args.source_commit is not None else git_head(args.dir)
        header, manifest = generate(args.dir, commit)
        if args.verify_vendored is not None:
            manifest_path = args.manifest or args.verify_vendored.with_suffix(".manifest.json")
            drift = [str(path) for path, data in ((args.verify_vendored, header), (manifest_path, manifest))
                     if path.read_bytes() != data]
            if drift:
                raise GenerationError("vendored drift: " + ", ".join(drift))
        else:
            targets = {args.out.resolve(), args.manifest_out.resolve()}
            if len(targets) != 2 or targets & {(args.dir / name).resolve() for name in INPUT_NAMES}:
                raise GenerationError("output paths must be distinct and cannot be fixture inputs")
            args.out.write_bytes(header)
            args.manifest_out.write_bytes(manifest)
    except (GenerationError, OSError, UnicodeError) as error:
        print(f"PARITY HEADER: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
