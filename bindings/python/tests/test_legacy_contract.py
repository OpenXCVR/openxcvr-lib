"""Legacy facade contract: strict CMIS revisions and the SFF-8472 page floor.

CMIS lower memory shorter than 128 bytes is a ValueError from the generated
decoder, before byte 1 or the revision table is consulted. An unsupported
revision byte raises ValueError with the exact facade message. SFF-8472
``a0h`` and ``a2h`` of 0–127 bytes are rejected independently; 128–255 are
zero-padded to 256; 256 and longer are unchanged.
"""

from __future__ import annotations

import pytest

from openxcvr import decode_cmis, decode_sff8472, decode_sff8472_union_view

_SFF8472_DECODERS = (decode_sff8472, decode_sff8472_union_view)
_ADMITTED_SFF8472 = 0x08  # schema models 0x01–0x0A


def _pattern(length: int, seed: int) -> bytes:
    return bytes((seed + i * 3) & 0xFF for i in range(length))


def _a0h(length: int) -> bytes:
    raw = bytearray(_pattern(length, 0x21))
    if length > 94:
        raw[94] = _ADMITTED_SFF8472
    return bytes(raw)


def _a2h(length: int) -> bytes:
    return _pattern(length, 0x5A)


def _zero_pad_256(buf: bytes) -> bytes:
    """Explicit 256-byte zero pad, not the facade helper under test."""
    assert len(buf) <= 256
    return buf + b"\x00" * (256 - len(buf))


@pytest.mark.parametrize("length", (0, 1, 2, 127))
def test_cmis_short_lower_is_value_error_before_revision(length: int) -> None:
    lower = bytearray(length)
    if length > 1:
        lower[1] = 0xAA  # unsupported; the floor must fail before this byte
    with pytest.raises(ValueError) as caught:
        decode_cmis({"lower": bytes(lower), "00h": bytes(128)})
    assert type(caught.value) is ValueError
    assert str(caught.value) == f"expected >=128 bytes, got {length}"
    assert "unsupported CMIS revision" not in str(caught.value)


@pytest.mark.parametrize("byte", (0x05, 0xAA, 0xFE, 0x55))
def test_cmis_unsupported_revision_exact_message(byte: int) -> None:
    lower = bytearray(128)
    lower[1] = byte
    with pytest.raises(ValueError) as caught:
        decode_cmis({"lower": bytes(lower), "00h": bytes(128)})
    assert str(caught.value) == f"unsupported CMIS revision byte 0x{byte:02X}"


def test_cmis_admitted_0x50_succeeds() -> None:
    lower = bytearray(128)
    lower[1] = 0x50
    result = decode_cmis({"lower": bytes(lower), "00h": bytes(128)})
    assert result["decode_status"] == "ok"
    assert result["module"]["cmis_revision"] == "5.0"


def test_cmis_missing_required_key_is_key_error() -> None:
    with pytest.raises(KeyError):
        decode_cmis({"00h": bytes(128)})
    lower = bytearray(128)
    lower[1] = 0x50
    with pytest.raises(KeyError):
        decode_cmis({"lower": bytes(lower)})


@pytest.mark.parametrize("decode", _SFF8472_DECODERS)
@pytest.mark.parametrize("length", (0, 1, 127))
def test_sff8472_short_a0h_and_a2h_fail_independently(decode, length: int) -> None:
    admitted = _a0h(256)
    full_a2h = _a2h(256)
    with pytest.raises(ValueError) as a0h_error:
        decode({"a0h": _a0h(length), "a2h": full_a2h})
    assert str(a0h_error.value) == f"sff-8472 a0h: expected >=128 bytes, got {length}"
    with pytest.raises(ValueError) as a2h_error:
        decode({"a0h": admitted, "a2h": _a2h(length)})
    assert str(a2h_error.value) == f"sff-8472 a2h: expected >=128 bytes, got {length}"


@pytest.mark.parametrize("decode", _SFF8472_DECODERS)
@pytest.mark.parametrize("length", (128, 255))
def test_sff8472_partial_page_matches_explicit_zero_pad(decode, length: int) -> None:
    a0h = _a0h(length)
    a2h = _a2h(length)
    short = decode({"a0h": a0h, "a2h": a2h})
    padded = decode({"a0h": _zero_pad_256(a0h), "a2h": _zero_pad_256(a2h)})
    assert short["decode_status"] == "ok"
    assert short == padded
    assert len(_zero_pad_256(a0h)) == 256
    assert len(_zero_pad_256(a2h)) == 256


@pytest.mark.parametrize("decode", _SFF8472_DECODERS)
def test_sff8472_256_succeeds(decode) -> None:
    result = decode({"a0h": _a0h(256), "a2h": _a2h(256)})
    assert result["decode_status"] == "ok"


@pytest.mark.parametrize("decode", _SFF8472_DECODERS)
def test_sff8472_300_byte_control_succeeds(decode) -> None:
    a0h = _a0h(300)
    a2h = _a2h(300)
    result = decode({"a0h": a0h, "a2h": a2h})
    prefix = decode({"a0h": a0h[:256], "a2h": a2h[:256]})
    assert result["decode_status"] == "ok"
    assert result == prefix


@pytest.mark.parametrize("decode", _SFF8472_DECODERS)
def test_sff8472_short_buffer_protocol_array_rejected(decode) -> None:
    import array

    short = array.array("B", [0] * 50)
    with pytest.raises(ValueError) as a0h_error:
        decode({"a0h": short, "a2h": _a2h(256)})
    assert str(a0h_error.value) == "sff-8472 a0h: expected >=128 bytes, got 50"
    with pytest.raises(ValueError) as a2h_error:
        decode({"a0h": _a0h(256), "a2h": short})
    assert str(a2h_error.value) == "sff-8472 a2h: expected >=128 bytes, got 50"
    # A non-buffer still raises TypeError.
    with pytest.raises(TypeError):
        decode({"a0h": "not-a-buffer", "a2h": _a2h(256)})  # type: ignore[dict-item]


@pytest.mark.parametrize("decode", _SFF8472_DECODERS)
def test_sff8472_missing_key_stays_key_error_and_non_buffer_stays_type_error(decode) -> None:
    with pytest.raises(KeyError):
        decode({"a2h": _a2h(256)})
    with pytest.raises(KeyError):
        decode({"a0h": _a0h(256)})
    with pytest.raises(TypeError):
        decode({"a0h": None, "a2h": _a2h(256)})
    with pytest.raises(TypeError):
        decode({"a0h": _a0h(256), "a2h": ["not", "bytes"]})
