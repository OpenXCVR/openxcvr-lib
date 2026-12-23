"""Unified golden parity: typed results equal the Rust core's bytes.

The corpus under ``tests/golden/unified/`` is generated from the Rust core by
``tools/regen-unified-goldens.sh`` and never edited. Each case opens the same
capture through this wrapper, serializes the typed results or open error
back to canonical JSON and compares bytes —
a wrapper that drops, renames or reinterprets a member fails. Opening needs
the native library (the ``library`` fixture); the count vectors are pure Python.

Corpus rule, shared with the Rust generator: every capture opens strictly,
except an SFF capture whose compliance byte is 0x00 (unspecified), which opens
only under ``assume_nearest_revision``; a refused strict open contributes its
typed ``unknown_revision`` error instead of an area result.
"""
from __future__ import annotations

import json
import os
from pathlib import Path

import pytest

from openxcvr import unified as u
from openxcvr._generated import unified_types as t

ROOT = Path(__file__).resolve().parents[3]
GOLDEN = ROOT / "tests/golden/unified"
FIXTURES = ROOT / "tests/fixtures"
FAMILIES = ("cmis", "sff-8636", "sff-8472")


@pytest.fixture
def library(monkeypatch):
    path = Path(os.environ.get("OPENXCVR_UNIFIED_LIBRARY") or
                Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) /
                "release/libopenxcvr_unified.so")
    assert path.is_file(), (
        "Build the required library: cargo build -p openxcvr-unified --release; "
        "set OPENXCVR_UNIFIED_LIBRARY to its path"
    )
    monkeypatch.setenv("OPENXCVR_UNIFIED_LIBRARY", str(path.resolve()))


def cases():
    for family in FAMILIES:
        suffix = ".a0h.bin" if family == "sff-8472" else ".lower.bin"
        stems = sorted(path.name.removesuffix(suffix)
                       for path in (FIXTURES / family).iterdir() if path.name.endswith(suffix))
        assert stems, f"{family}: no parity fixtures"
        yield from (pytest.param(family, stem, id=f"{family}/{stem}") for stem in stems)


def revision_byte(family: str, stem: str) -> int:
    if family == "sff-8472":
        return (FIXTURES / family / f"{stem}.a0h.bin").read_bytes()[94]
    return (FIXTURES / family / f"{stem}.lower.bin").read_bytes()[1]


def open_fixture(family: str, stem: str):
    # 0x00 is a defined "unspecified compliance" code in both SFF families:
    # decoding it needs the explicit opt-in, never a silent fallback.
    assume = family != "cmis" and revision_byte(family, stem) == 0
    return u.open_path(FIXTURES / family / stem, assume_nearest_revision=assume)


def error_json(error: u.XcvrError):
    members = {"kind": error.kind, "message": error.message}
    if error.subject is not None:
        members["subject"] = error.subject
    return members


def assert_golden(path: Path, typed):
    assert u.canonical_json(typed).encode("utf-8") == path.read_bytes(), str(path)


@pytest.mark.parametrize("family,stem", cases())
def test_golden_parity(family, stem, library):
    identity, media, refusal = (GOLDEN / family / f"{stem}.{suffix}.json"
                                for suffix in ("identity", "media", "open-error"))
    try:
        handle = open_fixture(family, stem)
    except u.XcvrError as error:
        assert error.kind == "unknown_revision"
        assert_golden(refusal, error_json(error))
        assert not os.path.lexists(identity) and not os.path.lexists(media)
        for area in ("status", "latched_flags", "monitoring", "firmware", "summary", "readings", "health"):
            assert not os.path.lexists(GOLDEN / family / f"{stem}.{area}.json")
        return

    with handle:
        assert not os.path.lexists(refusal), str(refusal)
        assert_golden(identity, handle.identity().to_json())
        typed = handle.media()
        assert isinstance(typed, t.Media)
        assert typed.connector is None or isinstance(typed.connector, t.Enumerated)
        assert typed.media_type is None or isinstance(typed.media_type, t.Enumerated)
        quantities = [typed.wavelength_nm, typed.wavelength_tolerance_nm, typed.max_power_w]
        assert typed.media_technology is None or isinstance(typed.media_technology, t.Enumerated)
        assert typed.power_class is None or 1 <= typed.power_class <= 8
        for cdr, bypass in ((typed.tx_cdr_supported, typed.tx_cdr_bypass_supported),
                            (typed.rx_cdr_supported, typed.rx_cdr_bypass_supported)):
            assert (bypass is not None) == (cdr is True)
        if typed.reach is not None:
            assert isinstance(typed.reach, t.Reach)
            quantities.extend((typed.reach.om3, typed.reach.cable_additional))
        assert all(value is None or type(value) is float for value in quantities)
        assert_golden(media, typed.to_json())
        for area, call, result_type in (
            ("status", "status", t.Status), ("latched_flags", "latched_flags", t.LatchedFlags),
            ("monitoring", "vdm", t.Monitoring), ("firmware", "firmware", t.Firmware),
            ("summary", "summary", u.Summary),
            ("readings", "readings", t.Readings), ("health", "health", t.Health),
        ):
            path = GOLDEN / family / f"{stem}.{area}.json"
            if area in {"readings", "health"} and not path.exists():
                continue
            try:
                result = getattr(handle, call)()
                assert isinstance(result, result_type)
                value = result.to_json()
            except u.XcvrError as error:
                assert error.kind in {"unsupported", "not_supplied", "state_changing_read", "invalid_data", "not_ready"}
                value = error_json(error)
            assert_golden(path, value)


def test_advertised_max_power(library):
    with open_fixture("cmis", "fboss-cmis-4-0-osfp-2x400g-dr4") as handle:
        named = handle.get("max_power_w")
        assert named.standard.decoded_revision == "4.0"
        assert type(named.value) is float and named.value == 17.0
        assert handle.media().max_power_w == 17.0
    with open_fixture("sff-8636", "synthetic-sff8636-rev2-12") as handle:
        assert "max_power_w" not in handle.media().to_json()["values"]
        with pytest.raises(u.XcvrError) as caught:
            handle.get("max_power_w")
        assert caught.value.kind == "not_supplied"


COUNT_WIRE = ('{"concept":"date_code.year","standard":{"assumed":false,'
              '"decoded_revision":"5.3","family":"cmis","reported_revision":83},'
              '"value":1152921504606847000}')


def test_count_above_two_53_recovers_exact_binary64_integer():
    # The canonical spelling 1152921504606847000 denotes 2**60, not the
    # integer obtained by reading its digits.
    value = t.Value.from_json(COUNT_WIRE)
    assert type(value.value) is int
    assert value.value == 2 ** 60
    assert u.canonical_json(value.to_json()) == COUNT_WIRE


@pytest.mark.parametrize("literal", ["9007199254740993", "1152921504606846976"])
def test_noncanonical_count_text_is_refused(literal):
    # 2**53+1 has no binary64 value of its own; the exact value of 2**60 is
    # not the canonical spelling. Neither spelling is accepted as text.
    bad = COUNT_WIRE.replace("1152921504606847000", literal)
    with pytest.raises(ValueError):
        t.Value.from_json(bad)


def test_plainly_parsed_count_fails_closed():
    # A plain json.loads keeps the literal digits: 2**53+1 is not a binary64
    # integer, so it is refused, never silently rounded; an exactly
    # representable count keeps its exact value through a plain parse.
    bad = json.loads(COUNT_WIRE.replace("1152921504606847000", "9007199254740993"))
    with pytest.raises(ValueError):
        t.Value.from_json(bad)
    good = json.loads(COUNT_WIRE)
    good["value"] = 2 ** 60
    assert t.Value.from_json(good).value == 2 ** 60


# Go's independent vector (bindings/go/unified/unified_test.go,
# TestCanonicalNumbers): the greatest uint64 that is an exact binary64
# integer, and the spelling CanonicalJSON emits for it. The next binary64
# integer is 2**64, which has no uint64.
LARGEST_U64 = 18446744073709549568
LARGEST_U64_SPELLING = "18446744073709550000"
FIRST_U64_OUT_OF_RANGE = 2 ** 64
FIRST_U64_OUT_OF_RANGE_SPELLING = "18446744073709552000"


def _count_wire(spelling: str) -> str:
    return COUNT_WIRE.replace("1152921504606847000", spelling)


def test_largest_u64_count_round_trips_for_wire_text_and_parsed_integer():
    wire = _count_wire(LARGEST_U64_SPELLING)
    decoded = t.Value.from_json(wire)
    assert type(decoded.value) is int
    assert decoded.value == LARGEST_U64
    assert u.canonical_json(decoded.to_json()) == wire
    parsed = json.loads(COUNT_WIRE)
    parsed["value"] = LARGEST_U64
    assert t.Value.from_json(parsed).value == LARGEST_U64


def test_first_count_outside_u64_is_refused_for_wire_text_and_parsed_integer():
    # The canonical spelling of 2**64 is a binary64 integer, so the wire
    # parser recovers 18446744073709551616. That integer is outside uint64
    # and must fail in the int path, not be kept. The same integer supplied
    # already parsed (not as text) fails the same bound.
    with pytest.raises(ValueError, match="unsigned 64-bit"):
        t.Value.from_json(_count_wire(FIRST_U64_OUT_OF_RANGE_SPELLING))
    parsed = json.loads(COUNT_WIRE)
    parsed["value"] = FIRST_U64_OUT_OF_RANGE
    with pytest.raises(ValueError, match="unsigned 64-bit"):
        t.Value.from_json(parsed)


@pytest.mark.parametrize("cable,expected", [
    (0, '{"om1":90,"om2":130,"om3":1340,"om4":440,"smf":26000}'),
    (4, '{"cable_additional":60,"cable_supported":44,"om1":90,"om2":130}'),
    (8, '{"cable_actual":44,"cable_additional":60,"om1":90,"om2":130}'),
])
def test_sfp_reaches_are_present_in_typed_media(library, cable, expected):
    # Independent Rev 12.4 §§6.1–6.6 witnesses, not generated fixture goldens.
    a0 = bytearray(128)
    a0[:3] = bytes([3, 4, 0x21 if cable else 7])
    a0[6], a0[8] = (0 if cable else 1), cable
    a0[14:20] = bytes([26, 255, 13, 9, 44, 0x86])
    a0[63] = sum(a0[:63]) & 255
    a0[94] = a0[95] = 9
    with u.open_bytes(bytes(a0)) as handle:
        media = handle.media()
        assert media.standard.decoded_revision == "12.4"
        assert isinstance(media.reach, t.Reach)
        assert u.canonical_json(media.to_json()["values"]["reach"]) == expected


def test_classic_application_list_from_real_cmis4(library):
    with open_fixture("cmis", "fboss-cmis-4-0-osfp-2x400g-dr4") as handle:
        named = handle.get("applications")
        apps = handle.media().applications
        assert named.standard.reported_revision == 0x40
        assert named.value == apps
        assert all(isinstance(app, t.Applications) for app in apps)
        assert [(a.host_interface_code, a.media_interface_code,
                 a.host_lane_count, a.media_lane_count) for a in apps] == [
            (0x50, 0x1C, 4, 4), (0x4C, 0x14, 1, 1), (0x52, 0x56, 8, 8)]


def test_sff_application_lists_keep_distinct_wire_identities(library):
    a0 = bytearray(96)
    a0[0], a0[6], a0[36], a0[92], a0[94] = 3, 8, 2, 0x10, 9
    with u.open_bytes(bytes(a0)) as handle:
        named = handle.get("applications")
        apps = handle.media().applications
        assert named.standard.decoded_revision == "12.4"
        assert named.value == apps
        assert [(a.compliance_namespace, a.compliance_byte, a.compliance_bit,
                 a.compliance_code, a.compliance_name) for a in apps] == [
            ("sff_8472_table_5_3", 6, 3, None, "1000BASE-T"),
            ("sff_8024_table_4_4", None, None, 2, "100GBASE-SR4 or 25GBASE-SR"),
        ]
        assert all(a.host_interface_code is None and a.media_lane_count is None for a in apps)
