"""Shared synthetic CMIS fixture builders and independent spec-table oracle helpers.

This module MUST remain strictly independent of production decoders and bindings:
it transcribes CMIS specification tables and constructs deterministic 128-byte
EEPROM page slices and parity goldens without importing `openxcvr`, loading files
from `bindings/`, or invoking any decoder subprocess.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
from typing import Mapping, Sequence

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_FIXTURE_DIR = REPO_ROOT / "tests" / "fixtures" / "cmis"
DEFAULT_GOLDEN_DIR_ROOT = REPO_ROOT / "tests" / "golden"

# ModuleState — Lower memory byte 3 bits 3-1 (CMIS 3.0 Tables 18/19; CMIS 5.2 Tables 8-6/8-7).
MODULE_STATE_NAMES: dict[int, str] = {
    0b000: "Reserved0",
    0b001: "ModuleLowPwr",
    0b010: "ModulePwrUp",
    0b011: "ModuleReady",
    0b100: "ModulePwrDn",
    0b101: "ModuleFault",
}

# Locked SFF-8024 schema enum names used by the synthetic QSFP-DD fixtures.
IDENTIFIER_NAMES: dict[int, str] = {0x18: "qsfp_dd"}
CONNECTOR_NAMES: dict[int, str] = {0x00: "unknown_or_unspecified"}

# Per-lane flag keys in the golden's alphabetical layout (CMIS Page 11h).
LANE_FLAG_KEYS: tuple[str, ...] = (
    "rx_power_high_alarm",
    "rx_power_low_alarm",
    "rx_power_high_warning",
    "rx_power_low_warning",
    "tx_bias_high_alarm",
    "tx_bias_low_alarm",
    "tx_bias_high_warning",
    "tx_bias_low_warning",
    "tx_power_high_alarm",
    "tx_power_low_alarm",
    "tx_power_high_warning",
    "tx_power_low_warning",
)


def pad_ascii(s: str, width: int) -> bytes:
    """Left-aligned ASCII, space-padded to `width`. Truncates if too long."""
    b = s.encode("ascii")
    if len(b) > width:
        b = b[:width]
    return b + b" " * (width - len(b))


def trim_ascii_sp(buf: bytes) -> str:
    """ASCII-decode, trimming trailing spaces (0x20) only."""
    return buf.decode("ascii").rstrip(" ")


def f16_encode(m: int, s: int) -> bytes:
    """CMIS F16: 11-bit mantissa m and 5-bit exponent s, value m*10^(s-24)."""
    assert 0 <= m <= 0x7FF and 0 <= s <= 0x1F
    return bytes([(s << 3) | (m >> 8), m & 0xFF])


def f16_value(m: int, s: int) -> float:
    """Decode CMIS F16 value from 11-bit mantissa m and 5-bit exponent s."""
    return m * (10.0 ** (s - 24))


def zero_page() -> bytes:
    """Return a 128-byte zero-filled CMIS page buffer."""
    return bytes(128)


def make_lower_memory(identifier: int, revision: int, byte2: int = 0x00) -> bytes:
    """Construct a 128-byte synthetic CMIS Lower Memory slice."""
    buf = bytearray(128)
    buf[0] = identifier
    buf[1] = revision
    buf[2] = byte2
    return bytes(buf)


def page_00h_checksum(buf: bytes | bytearray) -> int:
    """CMIS Page 00h PageChecksum: low-order 8 bits of sum of page-relative bytes 0..93."""
    return sum(buf[0:94]) & 0xFF


def make_page_00h(
    *,
    identifier: int,
    vendor_name: str,
    vendor_pn: str,
    vendor_rev: str,
    vendor_sn: str,
    date_code: str,
    clei_code: str = "",
) -> bytes:
    """Construct a 128-byte synthetic CMIS Upper Page 00h (Administrative) with checksum."""
    buf = bytearray(128)
    buf[0] = identifier
    buf[1:17] = pad_ascii(vendor_name, 16)
    buf[20:36] = pad_ascii(vendor_pn, 16)
    buf[36:38] = pad_ascii(vendor_rev, 2)
    buf[38:54] = pad_ascii(vendor_sn, 16)
    buf[54:62] = pad_ascii(date_code, 8)
    buf[62:72] = pad_ascii(clei_code, 10)
    buf[94] = page_00h_checksum(buf)
    return bytes(buf)


def pack_lane_nibbles(lane_vector: Sequence[int]) -> bytes:
    """Pack 8 4-bit lane values (odd lanes bits 3-0, even lanes bits 7-4) into 4 bytes."""
    assert len(lane_vector) == 8, f"expected 8 lane nibbles, got {len(lane_vector)}"
    return bytes(
        lane_vector[2 * i] | (lane_vector[2 * i + 1] << 4)
        for i in range(4)
    )


def dp_state_name(nibble: int, table: Mapping[int, str]) -> str:
    """Look up a revision-specific Data Path State nibble, rendering Unknown<n> if reserved."""
    try:
        return table[nibble]
    except KeyError:
        return f"Unknown{nibble}"


def module_state_name(code: int, table: Mapping[int, str] = MODULE_STATE_NAMES) -> str:
    """Look up ModuleState 3-bit code, rendering Unknown<code> if reserved."""
    try:
        return table[code]
    except KeyError:
        return f"Unknown{code}"


def lookup_fail_closed(kind: str, code: int) -> str:
    """Fail closed if an authored fixture populates an Application descriptor without enum tables."""
    raise NotImplementedError(
        f"{kind} interface id 0x{code:02X} named lookups are not carried by "
        "this builder; extend it from schemas/sff-8024/ before populating "
        "application descriptors"
    )


def app_entries(lower: bytes, page01h: bytes) -> list[dict]:
    """Decode advertised CMIS Application descriptors from Lower:86-117 and Page 01h:223-250."""
    entries: list[dict] = []
    tables = (
        ("lower", lower, 86, 8, 0),       # AppSel 1-8
        ("page01h", page01h, 95, 7, 8),   # AppSel 9-15
    )
    for _src, buf, start, count, base in tables:
        for i in range(count):
            off = start + 4 * i
            hif, mif, lanes, hlao = buf[off], buf[off + 1], buf[off + 2], buf[off + 3]
            if hif == 0xFF:
                break
            if mif == 0x00:
                continue
            entries.append(
                {
                    "app_code": base + i + 1,
                    "host_interface_id": hif,
                    "host_interface_name": lookup_fail_closed("host", hif),
                    "host_lane_count": lanes >> 4,
                    "host_lane_assignment_options": f"0x{hlao:02X}",
                    "media_interface_id": mif,
                    "media_interface_name": lookup_fail_closed("media", mif),
                    "media_lane_count": lanes & 0xF,
                }
            )
    return entries


@dataclass(frozen=True)
class CmisRevisionSpec:
    """Per-revision CMIS decode table differences for synthetic golden authoring."""

    dp_state_names: Mapping[int, str]
    flag_region_end: int
    flag_guard_error: str
    module_state_names: Mapping[int, str] = field(default_factory=lambda: MODULE_STATE_NAMES)
    identifier_names: Mapping[int, str] = field(default_factory=lambda: IDENTIFIER_NAMES)
    connector_names: Mapping[int, str] = field(default_factory=lambda: CONNECTOR_NAMES)
    spec_namespace: str = "cmis-5.3"
    spec_revision: str = "5.3"


def build_expected_golden(
    lower: bytes,
    p00: bytes,
    p01: bytes,
    p11: bytes,
    *,
    rev_spec: CmisRevisionSpec,
    stem: str,
    authored_at: str,
    authored_by: str,
    synthetic_note: str,
) -> dict:
    """Compute the expected synthetic parity golden from authored bytes + revision spec tables."""
    major, minor = lower[1] >> 4, lower[1] & 0xF
    memory_model = "flat" if lower[2] & 0x80 else "paged"
    module_state = module_state_name((lower[3] >> 1) & 0x7, rev_spec.module_state_names)
    interrupt_asserted = (lower[3] & 0x01) == 0

    temp_raw = int.from_bytes(lower[14:16], "big", signed=True)
    module_temperature_c = temp_raw / 256.0
    vcc_raw = int.from_bytes(lower[16:18], "big")
    module_voltage_v = vcc_raw * 100 / 1_000_000

    flags: dict = {
        "data_not_ready": None,
        "interrupt_asserted": interrupt_asserted,
        "temp_high_alarm": bool(lower[9] & 0x01),
        "temp_low_alarm": bool(lower[9] & 0x02),
        "supply_high_alarm": bool(lower[9] & 0x10),
        "supply_low_alarm": bool(lower[9] & 0x20),
        "lanes": [],
    }

    lanes: list[dict] = []
    for i in range(8):
        bias_code = (p01[160 - 128] >> 3) & 0x03
        if bias_code == 0x03:
            tx_bias_ma = None
        else:
            bias_raw = int.from_bytes(p11[42 + 2 * i : 44 + 2 * i], "big")
            tx_bias_ma = round(bias_raw * 0.002 * (1 << bias_code), 3)
        tx_power_raw = int.from_bytes(p11[26 + 2 * i : 28 + 2 * i], "big")
        rx_power_raw = int.from_bytes(p11[58 + 2 * i : 60 + 2 * i], "big")
        nibble = (p11[i // 2] >> ((i % 2) * 4)) & 0xF
        tx_fault = bool((p11[7] >> i) & 1)
        rx_los = bool((p11[19] >> i) & 1)
        lanes.append(
            {
                "dp_state": dp_state_name(nibble, rev_spec.dp_state_names),
                "index": i + 1,
                "rx_los": rx_los,
                "rx_power_mw": round(rx_power_raw * 0.0001, 4),
                "tx_bias_ma": tx_bias_ma,
                "tx_fault": tx_fault,
                "tx_power_mw": round(tx_power_raw * 0.0001, 4),
            }
        )
        flags["lanes"].append({key: False for key in LANE_FLAG_KEYS})

    if any(p11[6 : rev_spec.flag_region_end]):
        raise NotImplementedError(rev_spec.flag_guard_error)

    apps = app_entries(lower, p01)

    return {
        "_metadata": {
            "authored_at": authored_at,
            "authored_by": authored_by,
            "cmis_version": f"{major}.{minor}",
            "fixture": stem,
            "monitoring_stale": True,
            "schema_version": "openxcvr.golden.v1",
            "spec": rev_spec.spec_namespace,
            "spec_revision": rev_spec.spec_revision,
            "synthetic": True,
            "synthetic_note": synthetic_note,
            "vendor_strings_synthetic": True,
        },
        "applications": apps if apps else None,
        "checksums": None,
        "decode_status": "ok",
        "flags": flags,
        "identity": {
            "date_code": (
                trim_ascii_sp(p00[54:56])
                + trim_ascii_sp(p00[56:58])
                + trim_ascii_sp(p00[58:60])
            ),
            "vendor_name": trim_ascii_sp(p00[1:17]),
            "vendor_oui": f"{p00[17]:02X}:{p00[18]:02X}:{p00[19]:02X}",
            "vendor_pn": trim_ascii_sp(p00[20:36]),
            "vendor_rev": trim_ascii_sp(p00[36:38]),
            "vendor_sn": trim_ascii_sp(p00[38:54]),
        },
        "lanes": lanes,
        "module": {
            "cmis_revision": f"{major}.{minor}",
            "connector": {
                "name": rev_spec.connector_names[p00[75]],
                "raw": f"0x{p00[75]:02X}",
            },
            "identifier": {
                "name": rev_spec.identifier_names[lower[0]],
                "raw": f"0x{lower[0]:02X}",
            },
            "memory_model": memory_model,
            "module_state": module_state,
            "module_type": None,
        },
        "monitoring": {
            "module_temperature_c": module_temperature_c,
            "module_voltage_v": module_voltage_v,
        },
    }


def parse_builder_args(description: str | None, argv: Sequence[str]) -> argparse.Namespace:
    """Parse optional `--fixture-dir` and `--golden-dir` overrides for synthetic CMIS builders."""
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(
        "--fixture-dir",
        type=Path,
        default=None,
        help="override fixture output directory (default: tests/fixtures/cmis)",
    )
    parser.add_argument(
        "--golden-dir",
        type=Path,
        default=None,
        help="override golden output directory for <stem>.json (default: tests/golden/cmis)",
    )
    return parser.parse_args(list(argv))


def write_fixture_pages(
    fixture_dir: Path,
    stem: str,
    pages: Mapping[str, bytes],
    *,
    display_root: Path | None = None,
    verbose: bool = True,
) -> list[Path]:
    """Validate 128-byte slices and write `<stem>.<tag>.bin` files."""
    written: list[Path] = []
    for tag, buf in pages.items():
        assert len(buf) == 128, f"{stem}: page {tag} has {len(buf)} bytes, expected 128"
        out_path = fixture_dir / f"{stem}.{tag}.bin"
        out_path.write_bytes(buf)
        written.append(out_path)
        if verbose:
            shown = (
                out_path.relative_to(display_root)
                if display_root is not None and out_path.is_relative_to(display_root)
                else out_path
            )
            print(f"wrote {shown} ({len(buf)} bytes)")
    return written


def write_golden_json(
    golden_path: Path,
    golden: dict,
    *,
    indent: int = 2,
    sort_keys: bool = True,
    display_root: Path | None = None,
    verbose: bool = True,
) -> Path:
    """Write deterministic formatted golden JSON with trailing newline."""
    golden_path.parent.mkdir(parents=True, exist_ok=True)
    golden_path.write_text(
        json.dumps(golden, indent=indent, sort_keys=sort_keys) + "\n",
        encoding="utf-8",
    )
    if verbose:
        shown = (
            golden_path.relative_to(display_root)
            if display_root is not None and golden_path.is_relative_to(display_root)
            else golden_path
        )
        print(f"wrote {shown}")
    return golden_path
