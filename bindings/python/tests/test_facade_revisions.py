"""Facade admission against the Rust Rev constructors, not generated bindings."""
import json

import pytest

from openxcvr import decode_cmis, decode_sff8472, decode_sff8636
from tests.conftest import FIXTURE_ROOT

RUST_ACCEPTANCE = json.loads((FIXTURE_ROOT / "facade-revision-acceptance.json").read_text())


@pytest.mark.parametrize("family,decode,primary,offset,secondary,size", [
    ("cmis", decode_cmis, "lower", 1, "00h", 128),
    ("sff-8636", decode_sff8636, "lower", 1, "00h", 128),
    ("sff-8472", decode_sff8472, "a0h", 94, "a2h", 256),
])
def test_facade_revision_acceptance(family, decode, primary, offset, secondary, size):
    expected = RUST_ACCEPTANCE[family]
    assert len(expected) == 256
    mismatches = []
    for byte in range(256):
        raw = bytearray(size)
        raw[offset] = byte
        try:
            result = decode({primary: bytes(raw), secondary: bytes(size)})
        except ValueError as error:
            actual = "revision error" if f"revision byte 0x{byte:02X}" in str(error) else str(error)
        else:
            actual = result["decode_status"]
        want = "ok" if expected[byte] else "revision error"
        if actual != want:
            mismatches.append(f"0x{byte:02X}: got {actual}, want {want}")
    assert not mismatches, "\n".join(mismatches)
