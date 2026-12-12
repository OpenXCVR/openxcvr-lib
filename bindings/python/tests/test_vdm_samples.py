"""Bit-exact VDM samples from synthetic pages through the public decoder."""

import struct

import pytest

from openxcvr import decode_cmis


@pytest.mark.parametrize(
    "observable_type,raw,storage,expected",
    [
        # CmisF16 Rust golden bits: 2047 × 10^-24 and a noncanonical zero.
        (0x09, 0x07FF, "f16", 0x3BA35557A1555996),
        (0x09, 0xF800, "f16", 0x0000000000000000),
        (0x02, 0xFFFF, "i16", -1),
        (0x01, 0xFFFF, "u16", 65535),
    ],
)
def test_decode_cmis_vdm_sample(observable_type, raw, storage, expected):
    # 2Eh is not part of the VDM set; a zeroed 2Fh advertises one group.
    pages = {f"{page:02x}h": bytes(128) for page in range(0x20, 0x30) if page != 0x2E}
    pages["lower"] = bytes([0x18, 0x54]) + bytes(126)  # QSFP-DD, CMIS 5.4
    pages["00h"] = bytes(128)
    pages["20h"] = bytes([0, observable_type]) + bytes(126)
    pages["24h"] = raw.to_bytes(2, "big") + bytes(126)

    entry, = decode_cmis(pages)["vdm"]["observables"]
    assert entry["observable_type"] == observable_type
    assert entry["sample_raw"] == f"0x{raw:04X}"
    sample = entry["sample"]
    assert sample["storage"] == storage
    if storage == "f16":
        assert type(sample["value"]) is float
        assert int.from_bytes(struct.pack(">d", sample["value"]), "big") == expected
    else:
        assert type(sample["value"]) is int
        assert sample["value"] == expected
