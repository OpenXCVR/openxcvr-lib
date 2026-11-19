"""Integer boundaries of the unified JSON wire format; no native library required."""
import pytest

from openxcvr import unified


@pytest.mark.parametrize(("integer", "wire"), [
    (2**53 + 2, "9007199254740994"),
    (2**60, "1152921504606847000"),
    (-(2**60), "-1152921504606847000"),
    (2**68, "295147905179352830000"),  # RFC 8785 Appendix B
])
def test_exact_integer_uses_ecmascript_spelling(integer, wire):
    assert unified.canonical_json(integer) == wire


@pytest.mark.parametrize("integer", [2**53 + 1, -(2**53 + 1), 10**400])
def test_inexact_or_overflowing_integer_is_not_emitted(integer):
    with pytest.raises(ValueError):
        unified.canonical_json({"value": integer})


def test_reading_core_json_preserves_binary64_integer_value():
    # The shortest decimal is not the exact mathematical integer. The core
    # emits the former, while a caller of a typed count API needs the latter.
    wire = '{"value":1152921504606847000}'
    decoded = unified._load_native_json(wire)
    assert type(decoded["value"]) is int
    assert decoded["value"] == 2**60
    assert unified.canonical_json(decoded) == wire


def test_reading_noncanonical_wire_integer_does_not_silently_round():
    with pytest.raises(ValueError):
        unified._load_native_json('{"value":9007199254740993}')
