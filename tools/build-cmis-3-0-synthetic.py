#!/usr/bin/env python3
"""Emit the synthetic-cmis-3-0-qsfp-dd fixture .bin files and parity golden.

Companion to `tools/build-cmis-5-2-synthetic.py`. Durable byte-by-byte source
of truth with inline CMIS 3.0 spec citations (`CMIS3p0_Third_Party_Spec.pdf`,
QSFP-DD MSA, Rev 3.0, 2018-09-18).

The golden's expected semantics are derived from the authored bytes plus the
CMIS 3.0 spec tables cited inline — never by running a decoder and capturing
its output.

Run:
    python3 tools/build-cmis-3-0-synthetic.py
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
    pack_lane_nibbles,
    pad_ascii,
    parse_builder_args,
    write_fixture_pages,
    write_golden_json,
    zero_page,
)

FIXTURE_DIR = DEFAULT_FIXTURE_DIR
STEM = "synthetic-cmis-3-0-qsfp-dd"
GOLDEN_DIR_ROOT = DEFAULT_GOLDEN_DIR_ROOT
GOLDEN_PATH = GOLDEN_DIR_ROOT / "cmis" / f"{STEM}.json"

# Reserved-DPSM variant exercising CMIS 3.0 Table 66's reserved 5h-7h encodings
# alongside 0h/3h/4h controls (lanes 1..8 -> packed `50 76 43 30`).
RESERVED_STEM = "synthetic-cmis-3-0-qsfp-dd-dp-reserved"
RESERVED_GOLDEN_PATH = GOLDEN_DIR_ROOT / "cmis" / f"{RESERVED_STEM}.json"
RESERVED_AUTHORED_AT = "2026-10-22"
AUTHORED_BY_RESERVED = "ras + builder agent via tools/build-cmis-3-0-synthetic.py"
RESERVED_LANE_VECTOR = (0x0, 0x5, 0x6, 0x7, 0x3, 0x4, 0x0, 0x3)

# CMIS 3.0 § 1.7.7.1 Table 66 (5h-Fh are Reserved in CMIS 3.0).
DP_STATE_NAMES = {
    0x0: "Reserved0",
    0x1: "DpDeactivated",
    0x2: "DpInit",
    0x3: "DpDeinit",
    0x4: "DpActivated",
}

AUTHORED_AT = "2026-10-18"
AUTHORED_BY = "ras + claude-opus-4-8 via tools/build-cmis-3-0-synthetic.py"

_BASELINE_SYNTHETIC_NOTE = (
    "Limited synthetic parity golden, NOT a hardware oracle: every "
    "byte is hand-authored by tools/build-cmis-3-0-synthetic.py and "
    "the expected semantics derive from the CMIS 3.0 spec "
    "(CMIS3p0_Third_Party_Spec.pdf) applied to those bytes, not from "
    "a decoder run. Device revision is CMIS 3.0 (Lower:1=0x30); the "
    "canonical schema namespace every generated decoder is emitted "
    "from is cmis-5.3 (schemas/cmis) — no cmis-3.0 namespace exists. "
    "Every field this fixture exercises was verified to agree in "
    "offsets and encodings between CMIS 3.0 and CMIS 5.2/5.3: rev "
    "byte and Flat_mem "
    "(Table 18), ModuleState 000b=Reserved and Interrupt bit "
    "(Tables 18/19), module flags byte 9 (Table 21), temp/voltage "
    "monitors bytes 14-17 (Table 22), AppSel 1-8 descriptors at "
    "Lower 86-117 (Table 26), Data Path State 0h=Reserved with "
    "1h=Deactivated (Tables 65/66), lane monitors and the Page 01h:160 "
    "bias multiplier (Tables 70/45). Zeroed pages carry no "
    "field-content semantics: dp_state Reserved0 on every lane, "
    "no advertised Applications, 0.0 monitors. Nonconformance "
    "disclosure: the all-zero Application advertisement is an "
    "intentional nonconforming fixture — CMIS 3.0 § 1.7.2.7 "
    "requires every module to advertise at least one Application "
    "and requires FFh in the Host Electrical Code of the first "
    "unused Table 26 entry, and this fixture does neither. The "
    "authored bytes are preserved as-is; the golden's "
    "applications:null and decode_status:\"ok\" are the structural "
    "decode of those bytes — \"ok\" is decode-success, not "
    "conformance. Do not use as a "
    "field-round-trip or vendor-identity oracle."
)

_RESERVED_SYNTHETIC_NOTE = (
    "Limited synthetic parity golden, NOT a hardware oracle: every "
    "byte is hand-authored by tools/build-cmis-3-0-synthetic.py and "
    "the expected semantics derive from the CMIS 3.0 spec "
    "(CMIS3p0_Third_Party_Spec.pdf) applied to those bytes, not from "
    "a decoder run. Device revision is CMIS 3.0 (Lower:1=0x30); the "
    "canonical schema namespace every generated decoder is emitted "
    "from is cmis-5.3 (schemas/cmis) — no cmis-3.0 namespace exists. "
    "This variant exercises CMIS 3.0 § 1.7.7.1 Table 66 reserved "
    "Data Path State encodings: the Page 11h lane vector "
    "(lanes 1..8) is 0h, 5h, 6h, 7h, 3h, 4h, 0h, 3h — packed per "
    "Table 65 as 50 76 43 30 — so 5h/6h/7h are Reserved in 3.0 and "
    "render Unknown5/Unknown6/Unknown7 (the DPTxTurnOn/DPTxTurnOff/"
    "DPInitialized meanings only exist from CMIS 4.0 Table 8-58 on), "
    "while the controls render 0h Reserved (Reserved0), 3h Deinit "
    "(DpDeinit) and 4h Activated (DpActivated). Fields verified to "
    "agree in offsets and encodings between CMIS 3.0 and CMIS 5.2/5.3 "
    "are as the baseline fixture: rev byte and Flat_mem (Table 18), "
    "ModuleState 000b=Reserved and Interrupt bit (Tables 18/19), "
    "module flags byte 9 (Table 21), temp/voltage monitors bytes "
    "14-17 (Table 22), AppSel 1-8 descriptors at Lower 86-117 "
    "(Table 26), Data Path State packing and Table 66 meanings "
    "(Tables 65/66), lane monitors and the Page 01h:160 bias "
    "multiplier (Tables 70/45). The remaining Page 11h bytes are "
    "zero: lane flags (Tables 67-69) and lane monitors (Table 70) "
    "carry no content. Nonconformance disclosure: the all-zero "
    "Application advertisement is an intentional nonconforming "
    "fixture — CMIS 3.0 § 1.7.2.7 requires every module to advertise "
    "at least one Application and requires FFh in the Host Electrical "
    "Code of the first unused Table 26 entry, and this fixture does "
    "neither. The authored bytes are preserved as-is; the golden's "
    "applications:null and decode_status:\"ok\" are the structural "
    "decode of those bytes — \"ok\" is decode-success, not "
    "conformance. Do not use as a field-round-trip or vendor-identity "
    "oracle."
)

# Tables 67-69 place CMIS 3.0 lane flags at flat bytes 134-152 (page-relative 6-24);
# flat byte 153 (page-relative 25) is Reserved per Table 70.
CMIS_3_0_SPEC = CmisRevisionSpec(
    dp_state_names=DP_STATE_NAMES,
    flag_region_end=25,
    flag_guard_error=(
        "non-zero Page 11h flag region (bytes 134-152): transcribe CMIS 3.0 "
        "Tables 67-69 flag offsets in tools/build-cmis-3-0-synthetic.py "
        "before authoring flag content"
    ),
)


def lower_memory() -> bytes:
    """Lower memory (128 bytes). CMIS 3.0 § 1.7.2 / Table 18."""
    return make_lower_memory(identifier=0x18, revision=0x30, byte2=0x00)


def page_00h() -> bytes:
    """Upper Page 00h (Administrative). CMIS 3.0 § 1.7.3 (checksum § 1.7.3.15)."""
    return make_page_00h(
        identifier=0x18,
        vendor_name="CMIS_3_0_SYNTH",
        vendor_pn="FIXTURE-30-SYNTH",
        vendor_rev="00",
        vendor_sn="SYNTHETIC0000003",
        date_code="18091800",
        clei_code="",
    )


def page_01h() -> bytes:
    """Upper Page 01h (Application Advertising). CMIS 3.0 § 1.7.4."""
    return zero_page()


def page_02h() -> bytes:
    """Upper Page 02h (Thresholds). CMIS 3.0 § 1.7.5."""
    return zero_page()


def page_10h() -> bytes:
    """Upper Page 10h (Lane Control). CMIS 3.0 § 1.7.6."""
    return zero_page()


def page_11h() -> bytes:
    """Upper Page 11h (Lane Status + DPSM). CMIS 3.0 § 1.7.7."""
    return zero_page()


def page_11h_reserved() -> bytes:
    """Reserved-DPSM variant of Upper Page 11h. CMIS 3.0 § 1.7.7 Tables 65/66."""
    packed = pack_lane_nibbles(RESERVED_LANE_VECTOR)
    assert packed == bytes.fromhex("50764330"), (
        f"reserved lane vector mispacked: {packed.hex()}"
    )
    buf = bytearray(128)
    buf[0:4] = packed
    return bytes(buf)


def _dp_state_name(nibble: int) -> str:
    return dp_state_name(nibble, DP_STATE_NAMES)


def _module_state_name(code: int) -> str:
    return module_state_name(code, MODULE_STATE_NAMES)


def expected_golden(
    lower: bytes, p00: bytes, p01: bytes, p11: bytes, *, reserved_variant: bool = False
) -> dict:
    """Expected decode of the authored bytes, from CMIS 3.0 tables only."""
    return build_expected_golden(
        lower,
        p00,
        p01,
        p11,
        rev_spec=CMIS_3_0_SPEC,
        stem=RESERVED_STEM if reserved_variant else STEM,
        authored_at=RESERVED_AUTHORED_AT if reserved_variant else AUTHORED_AT,
        authored_by=AUTHORED_BY_RESERVED if reserved_variant else AUTHORED_BY,
        synthetic_note=_RESERVED_SYNTHETIC_NOTE if reserved_variant else _BASELINE_SYNTHETIC_NOTE,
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
    reserved_pages = {**pages, "page-11h": page_11h_reserved()}

    fixture_display = None if args.fixture_dir is not None else fixture_dir.parent.parent.parent
    golden_display = None if args.golden_dir is not None else GOLDEN_DIR_ROOT

    variants = [
        (STEM, pages, args.golden_dir / f"{STEM}.json" if args.golden_dir else GOLDEN_PATH),
        (
            RESERVED_STEM,
            reserved_pages,
            args.golden_dir / f"{RESERVED_STEM}.json" if args.golden_dir else RESERVED_GOLDEN_PATH,
        ),
    ]
    for stem, variant_pages, golden_path in variants:
        write_fixture_pages(fixture_dir, stem, variant_pages, display_root=fixture_display)
        golden = expected_golden(
            variant_pages["lower"],
            variant_pages["page-00h"],
            variant_pages["page-01h"],
            variant_pages["page-11h"],
            reserved_variant=(stem == RESERVED_STEM),
        )
        write_golden_json(golden_path, golden, indent=2, sort_keys=True, display_root=golden_display)

    return 0


__all__ = [
    "AUTHORED_AT",
    "AUTHORED_BY",
    "AUTHORED_BY_RESERVED",
    "CONNECTOR_NAMES",
    "DP_STATE_NAMES",
    "FIXTURE_DIR",
    "GOLDEN_DIR_ROOT",
    "GOLDEN_PATH",
    "IDENTIFIER_NAMES",
    "MODULE_STATE_NAMES",
    "RESERVED_AUTHORED_AT",
    "RESERVED_GOLDEN_PATH",
    "RESERVED_LANE_VECTOR",
    "RESERVED_STEM",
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
    "page_11h_reserved",
]


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
