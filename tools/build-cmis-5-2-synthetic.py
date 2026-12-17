#!/usr/bin/env python3
"""Emit the synthetic-cmis-5-2-qsfp-dd fixture .bin files and parity golden.

Durable source of truth for the synthetic CMIS 5.2 fixture under
`tests/fixtures/cmis/` (`OIF-CMIS-05.2.pdf`, OIF, 2022-04-27).

The golden's expected semantics are derived from the authored bytes plus the
CMIS 5.2 spec tables cited inline — never by running a decoder and capturing
its output.

Run:
    python3 tools/build-cmis-5-2-synthetic.py
"""

from __future__ import annotations

import pathlib
import sys

_TOOLS_DIR = str(pathlib.Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from openxcvr_tools.cmis_synthetic import (  # noqa: E402
    CONNECTOR_NAMES,
    DEFAULT_FIXTURE_DIR,
    DEFAULT_GOLDEN_DIR_ROOT,
    IDENTIFIER_NAMES,
    MODULE_STATE_NAMES,
    CmisRevisionSpec,
    build_expected_golden,
    dp_state_name,
    make_lower_memory,
    make_page_00h,
    module_state_name,
    pad_ascii,
    parse_builder_args,
    write_fixture_pages,
    write_golden_json,
    zero_page,
)

FIXTURE_DIR = DEFAULT_FIXTURE_DIR
STEM = "synthetic-cmis-5-2-qsfp-dd"
GOLDEN_DIR_ROOT = DEFAULT_GOLDEN_DIR_ROOT
GOLDEN_PATH = GOLDEN_DIR_ROOT / "cmis" / f"{STEM}.json"

# CMIS 5.2 § 8.10.1 Table 8-77 (8h-Fh are Reserved).
DP_STATE_NAMES = {
    0x0: "Reserved0",
    0x1: "DpDeactivated",
    0x2: "DpInit",
    0x3: "DpDeinit",
    0x4: "DpActivated",
    0x5: "DpTxTurnOn",
    0x6: "DpTxTurnOff",
    0x7: "DpInitialized",
}

AUTHORED_AT = "2026-10-18"
AUTHORED_BY = "ras + claude-opus-4-8 via tools/build-cmis-5-2-synthetic.py"

_SYNTHETIC_NOTE = (
    "Limited synthetic parity golden, NOT a hardware oracle: every "
    "byte is hand-authored by tools/build-cmis-5-2-synthetic.py and "
    "the expected semantics derive from the CMIS 5.2 spec "
    "(OIF-CMIS-05.2.pdf) applied to those bytes, not from a decoder "
    "run. Device revision is CMIS 5.2 (Lower:1=0x52); the canonical "
    "schema namespace every generated decoder is emitted from is "
    "cmis-5.3 (schemas/cmis). Every field this fixture exercises "
    "was verified to agree in offsets and encodings between CMIS "
    "5.2 and CMIS 5.3: rev byte and MemoryModel (Table 8-5), "
    "ModuleState 000b=Reserved and InterruptDeasserted bit "
    "(Tables 8-6/8-7), module flags byte 9 (Table 8-9), temp/voltage "
    "monitors bytes 14-17 (Table 8-10), AppSel 1-8 descriptors at "
    "Lower 86-117 (Table 8-20) and AppSel 9-15 at Page 01h:223-250 "
    "(Table 8-53), Data Path State 0h=Reserved with 1h=DPDeactivated "
    "(Tables 8-76/8-77), lane monitors and the Page 01h:160 bias "
    "multiplier (Tables 8-82/8-47). Zeroed pages carry no "
    "field-content semantics: dp_state Reserved0 on every lane, no "
    "advertised Applications, 0.0 monitors. Nonconformance "
    "disclosure: the all-zero Application advertisement is an "
    "intentional nonconforming fixture — CMIS 5.2 § 8.2.11 "
    "requires every module to advertise at least one Application "
    "and requires FFh in the HostInterfaceID of the first unused "
    "Application Descriptor, and this fixture does neither. The "
    "authored bytes are preserved as-is; the golden's "
    "applications:null and decode_status:\"ok\" are the structural "
    "decode of those bytes — \"ok\" is decode-success, not "
    "conformance. Do not use as a "
    "field-round-trip or vendor-identity oracle."
)

# Table 8-75 places CMIS 5.2 Lane-specific Flags at flat bytes 134-153 (page-relative 6-25).
CMIS_5_2_SPEC = CmisRevisionSpec(
    dp_state_names=DP_STATE_NAMES,
    flag_region_end=26,
    flag_guard_error=(
        "non-zero Page 11h flag region (bytes 134-153): transcribe CMIS 5.2 "
        "Tables 8-79..8-81 flag offsets in tools/build-cmis-5-2-synthetic.py "
        "before authoring flag content"
    ),
)


def lower_memory() -> bytes:
    """Lower memory (128 bytes). CMIS 5.2 § 8.2 Table 8-5."""
    return make_lower_memory(identifier=0x18, revision=0x52, byte2=0x00)


def page_00h() -> bytes:
    """Page 00h (Administrative). CMIS 5.2 § 8.3 Table 8-23 (checksum § 8.3.11)."""
    return make_page_00h(
        identifier=0x18,
        vendor_name="CMIS_5_2_SYNTH",
        vendor_pn="FIXTURE-SYNTH-V1",
        vendor_rev="00",
        vendor_sn="SYNTHETIC0000001",
        date_code="22042700",
        clei_code="",
    )


def page_01h() -> bytes:
    """Page 01h (Advertising). CMIS 5.2 § 8.4."""
    return zero_page()


def page_02h() -> bytes:
    """Page 02h (Thresholds). CMIS 5.2 § 8.5."""
    return zero_page()


def page_10h() -> bytes:
    """Banked Page 10h (Lane Control and Data Path Control). CMIS 5.2 § 8.9."""
    return zero_page()


def page_11h() -> bytes:
    """Banked Page 11h (Lane Status and Data Path Status). CMIS 5.2 § 8.10."""
    return zero_page()


def _dp_state_name(nibble: int) -> str:
    return dp_state_name(nibble, DP_STATE_NAMES)


def _module_state_name(code: int) -> str:
    return module_state_name(code, MODULE_STATE_NAMES)


def expected_golden(lower: bytes, p00: bytes, p01: bytes, p11: bytes) -> dict:
    """Expected decode of the authored bytes, from CMIS 5.2 tables only."""
    return build_expected_golden(
        lower,
        p00,
        p01,
        p11,
        rev_spec=CMIS_5_2_SPEC,
        stem=STEM,
        authored_at=AUTHORED_AT,
        authored_by=AUTHORED_BY,
        synthetic_note=_SYNTHETIC_NOTE,
    )


def main(argv: list[str] | None = None) -> int:
    args = parse_builder_args(__doc__, [] if argv is None else argv)
    fixture_dir = args.fixture_dir if args.fixture_dir is not None else FIXTURE_DIR
    if args.fixture_dir is not None:
        fixture_dir.mkdir(parents=True, exist_ok=True)
    if not fixture_dir.is_dir():
        print(f"error: fixture dir not found: {fixture_dir}", file=sys.stderr)
        return 2

    pages = {
        "lower": lower_memory(),
        "page-00h": page_00h(),
        "page-01h": page_01h(),
        "page-02h": page_02h(),
        "page-10h": page_10h(),
        "page-11h": page_11h(),
    }

    fixture_display = None if args.fixture_dir is not None else fixture_dir.parent.parent.parent
    golden_display = None if args.golden_dir is not None else GOLDEN_DIR_ROOT
    golden_path = args.golden_dir / f"{STEM}.json" if args.golden_dir else GOLDEN_PATH

    write_fixture_pages(fixture_dir, STEM, pages, display_root=fixture_display)
    golden = expected_golden(pages["lower"], pages["page-00h"], pages["page-01h"], pages["page-11h"])
    write_golden_json(golden_path, golden, indent=2, sort_keys=True, display_root=golden_display)
    return 0


__all__ = [
    "AUTHORED_AT",
    "AUTHORED_BY",
    "CONNECTOR_NAMES",
    "DP_STATE_NAMES",
    "FIXTURE_DIR",
    "GOLDEN_DIR_ROOT",
    "GOLDEN_PATH",
    "IDENTIFIER_NAMES",
    "MODULE_STATE_NAMES",
    "STEM",
    "expected_golden",
    "lower_memory",
    "main",
    "pad_ascii",
    "page_00h",
    "page_01h",
    "page_02h",
    "page_10h",
    "page_11h",
]


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
