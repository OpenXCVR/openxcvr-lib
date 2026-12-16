"""Verify CMIS Tx-bias scaling uses the generated Page 01h decoder."""
from __future__ import annotations

import pathlib

import pytest

from openxcvr import decode_cmis
from openxcvr._generated.cmis_page01h_advertising import CmisPage01hAdvertising


REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
FIXTURE_STEM = "synthetic-cmis-3-0-qsfp-dd-dp-reserved"


def _fixture_pages() -> dict[str, bytearray]:
    base = REPO_ROOT / "tests" / "fixtures" / "cmis"
    return {
        "lower": bytearray((base / f"{FIXTURE_STEM}.lower.bin").read_bytes()),
        "00h": bytearray((base / f"{FIXTURE_STEM}.page-00h.bin").read_bytes()),
        "01h": bytearray((base / f"{FIXTURE_STEM}.page-01h.bin").read_bytes()),
        "11h": bytearray((base / f"{FIXTURE_STEM}.page-11h.bin").read_bytes()),
    }


@pytest.mark.parametrize(
    ("code", "expected_mult"),
    [(0, 1), (1, 2), (2, 4), (3, None)],
)
def test_cmis_tx_bias_scaling_uses_generated_page01h_field(
    monkeypatch, code: int, expected_mult: int | None
) -> None:
    pages = _fixture_pages()
    CmisPage01hAdvertising.set_tx_bias_current_scaling_factor(pages["01h"], code)
    # Set lane 1 raw LaserBiasTx (Page 11h:170..171 = offset 42..43) to 0x1000 (4096).
    pages["11h"][42] = 0x10
    pages["11h"][43] = 0x00

    called = []
    real_decode = CmisPage01hAdvertising.decode

    def spy_decode(buf: bytes) -> CmisPage01hAdvertising:
        decoded = real_decode(buf)
        called.append(decoded.tx_bias_current_scaling_factor)
        return decoded

    monkeypatch.setattr(CmisPage01hAdvertising, "decode", staticmethod(spy_decode))

    result = decode_cmis({k: bytes(v) for k, v in pages.items()})
    assert called == [code]
    expected_ma = None if expected_mult is None else round(4096 * 0.002 * expected_mult, 3)
    assert result["lanes"][0]["tx_bias_ma"] == expected_ma


def test_cmis_short_page01h_fails_closed_via_generated_decoder() -> None:
    pages = _fixture_pages()
    pages["01h"] = pages["01h"][:64]
    with pytest.raises(ValueError, match=r"expected >=128 bytes"):
        decode_cmis({k: bytes(v) for k, v in pages.items()})
