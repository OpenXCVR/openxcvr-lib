"""Unified golden parity: the typed identity equals the Rust core's bytes.

The corpus under ``tests/golden/unified/`` is generated from the Rust core by
``tools/regen-unified-goldens.sh`` and never edited. Each case opens the same
capture through this wrapper, serializes the typed result (identity, or the
typed open error) back to canonical JSON and compares bytes — a wrapper that
drops, renames or reinterprets a member fails. Opening needs the native
library (the ``library`` fixture); the count vectors are pure Python.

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
    return sorted(str(path.relative_to(GOLDEN))
                  for family in FAMILIES
                  for path in (GOLDEN / family).glob("*.json"))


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


@pytest.mark.parametrize("case", cases())
def test_golden_parity(case, library):
    family, _, name = case.partition("/")
    golden = (GOLDEN / case).read_text()
    if name.endswith(".open-error.json"):
        with pytest.raises(u.XcvrError) as caught:
            open_fixture(family, name[:-len(".open-error.json")])
        error = caught.value
        assert error.kind == "unknown_revision"
        typed = error_json(error)
    else:
        stem = name[:-len(".identity.json")]
        with open_fixture(family, stem) as handle:
            typed = handle.identity().to_json()
    assert u.canonical_json(typed) == golden


def test_corpus_covers_every_capture(library):
    # The golden corpus follows the fixtures; a capture with no golden is a
    # regeneration gap, not a silent skip.
    goldens = {case.rsplit("/", 1)[1].removesuffix(".identity.json")
               .removesuffix(".open-error.json") for case in cases()}
    for family in FAMILIES:
        for path in (FIXTURES / family).iterdir():
            name = path.name
            if name.endswith((".lower.bin", ".a0h.bin")):
                assert name.removesuffix(".lower.bin").removesuffix(".a0h.bin") in goldens, \
                    f"{family}/{name} has no unified golden"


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
