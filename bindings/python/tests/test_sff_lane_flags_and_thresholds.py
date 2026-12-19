"""Per-lane signal flags and threshold evaluation for the SFF facades.

Mirrors the Go facade tests and the Rust surface's own tests: the unified
LaneStatus vocabulary (openxcvr-core ``types::LaneStatus``) for the
per-lane signal flags, and the ``evaluate_thresholds`` pure decisions
against the checked-in fixtures. Expected values are an independent oracle
transcribed from the specs' bit tables and the fixture bytes, not from
generator output.
"""

from __future__ import annotations

from pathlib import Path

import pytest

from openxcvr import (
    decode_sff8472_lane_signal_flags,
    decode_sff8636_lane_signal_flags,
    evaluate_sff8472_thresholds,
    evaluate_sff8636_thresholds,
)

FIXTURES = Path(__file__).parents[2] / ".." / "tests" / "fixtures"
FIXTURES = FIXTURES.resolve()


def _read(path) -> bytes:
    with open(path, "rb") as f:
        return f.read()


def _within_bounds(evaluation: dict) -> bool:
    return not any(evaluation[k] for k in ("high_alarm", "low_alarm", "high_warning", "low_warning"))


# --- SFF-8636 lane signal flags -------------------------------------------


def test_sff8636_lane_signal_flags_fixture():
    lower = _read(f"{FIXTURES}/sff-8636/finisar-ftlc9551repm-100g-sr4.lower.bin")
    lanes = decode_sff8636_lane_signal_flags({"lower": lower})
    assert len(lanes) == 4
    bit = lambda b, n: bool((b >> n) & 1)  # noqa: E731
    for i, lane in enumerate(lanes):
        assert lane["index"] == i + 1
        assert lane["tx_los"] == bit(lower[3], 4 + i)  # Table 6-5, byte 3 hi nibble
        assert lane["rx_los"] == bit(lower[3], i)  # byte 3 lo nibble
        assert lane["tx_adaptive_eq_fault"] == bit(lower[4], 4 + i)  # byte 4 hi nibble
        assert lane["tx_fault"] == bit(lower[4], i)  # byte 4 lo nibble
        assert lane["tx_cdr_lol"] == bit(lower[5], 4 + i)  # byte 5 hi nibble
        assert lane["rx_cdr_lol"] == bit(lower[5], i)  # byte 5 lo nibble
        assert lane["tx_disable"] == bit(lower[86], i)  # byte 86
    # The fixture latches every LOS and CDR LOL bit and no fault bits.
    assert lanes[0]["tx_los"] is True and lanes[0]["rx_los"] is True
    assert lanes[0]["tx_adaptive_eq_fault"] is False


@pytest.mark.parametrize(
    ("rev", "modeled"),
    [
        (0x03, False),  # rev 1.3
        (0x05, False),  # rev 1.5
        (0x06, True),  # rev 2.0 — schema `since: "2.0"`
        (0x0A, True),  # rev 2.12
        (0x00, True),  # unadmitted byte → union view (Sff8636Module::new)
        (0x7F, True),
    ],
)
def test_sff8636_adaptive_eq_revision_window(rev: int, modeled: bool):
    lower = bytearray(128)
    lower[1] = rev
    lower[4] = 0xF0  # every Tx adaptive-EQ bit set
    lanes = decode_sff8636_lane_signal_flags({"lower": bytes(lower)})
    assert ("tx_adaptive_eq_fault" in lanes[0]) is modeled
    if modeled:
        assert lanes[0]["tx_adaptive_eq_fault"] is True


# --- SFF-8472 lane signal flags -------------------------------------------


def test_sff8472_lane_signal_flags_fixture():
    a0h = _read(f"{FIXTURES}/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a0h.bin")
    a2h = _read(f"{FIXTURES}/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a2h.bin")
    lanes = decode_sff8472_lane_signal_flags({"a0h": a0h, "a2h": a2h})
    assert len(lanes) == 1
    lane = lanes[0]
    assert lane["index"] == 1
    assert lane["rx_los"] == bool((a2h[110] >> 1) & 1)  # Table 9-16 b110.1
    assert lane["tx_fault"] == bool((a2h[110] >> 2) & 1)  # b110.2
    assert lane["tx_disable"] == bool((a2h[110] >> 7) & 1)  # b110.7
    assert a0h[94] == 0x03  # rev 10.2 — pre-12.5
    assert "tx_adaptive_eq_fault" not in lane
    # SFF-8472 defines no Tx LOS / CDR LOL flags.
    for key in ("tx_los", "tx_cdr_lol", "rx_cdr_lol"):
        assert key not in lane


@pytest.mark.parametrize(
    ("rev", "modeled"),
    [
        (0x01, False),  # rev 9.3
        (0x08, False),  # rev 12.3
        (0x09, True),  # rev 12.4
        (0x0A, True),  # rev 12.5
        (0x00, True),  # unadmitted byte → union view (Sff8472Module::new)
    ],
)
def test_sff8472_adaptive_eq_revision_window(rev: int, modeled: bool):
    a0h = bytearray(256)
    a0h[94] = rev
    a2h = bytearray(256)
    a2h[118] = 0x10  # A2h:118.4 Adaptive Input EQ Fail
    lanes = decode_sff8472_lane_signal_flags({"a0h": bytes(a0h), "a2h": bytes(a2h)})
    assert ("tx_adaptive_eq_fault" in lanes[0]) is modeled
    if modeled:
        assert lanes[0]["tx_adaptive_eq_fault"] is True


# --- SFF-8472 threshold evaluation ----------------------------------------


def test_evaluate_sff8472_thresholds_finisar():
    stem = "finisar-ftlx8571d3bcl-mup0wb0"
    result = evaluate_sff8472_thresholds(
        {"a0h": _read(f"{FIXTURES}/sff-8472/{stem}.a0h.bin"), "a2h": _read(f"{FIXTURES}/sff-8472/{stem}.a2h.bin")}
    )
    # temp 10.10 °C vs 78/-13/73/-8, vcc 3.3162 vs 3.7/2.9/3.6/3.0, bias
    # 7.176 vs 13.2/4.0/12.6/5.0, tx 0.5846 vs 1.0/0.2512/0.7943/0.3162.
    for name in ("temperature", "supply_voltage", "tx_bias", "tx_power"):
        assert _within_bounds(result[name]), name
    # rx 0.0 mW vs 1.0/0.01/0.7943/0.0158: genuine low alarm and warning.
    assert result["rx_power"]["low_alarm"] is True
    assert result["rx_power"]["low_warning"] is True
    assert result["rx_power"]["high_alarm"] is False
    assert result["rx_power"]["high_warning"] is False


def test_evaluate_sff8472_thresholds_zero_sets_stay_within_bounds():
    for stem in ("synthetic-extcal-sfp10g-sr", "synthetic-sfp28-25g-sr"):
        result = evaluate_sff8472_thresholds(
            {
                "a0h": _read(f"{FIXTURES}/sff-8472/{stem}.a0h.bin"),
                "a2h": _read(f"{FIXTURES}/sff-8472/{stem}.a2h.bin"),
            }
        )
        for name in ("temperature", "supply_voltage", "tx_bias", "tx_power", "rx_power"):
            assert _within_bounds(result[name]), (stem, name)


@pytest.mark.parametrize("disabled", [False, True])
def test_evaluate_sff8472_thresholds_applies_external_calibration(disabled):
    # The same synthetic pages feed the unified Rust health test.
    base = FIXTURES / "sff-8472-thresholds"
    a0h = _read(base / "external-calibration.a0h.bin")
    a2h = _read(base / "external-calibration.a2h.bin")
    if disabled:
        a2h = bytes(40) + a2h[40:]
    result = evaluate_sff8472_thresholds({"a0h": a0h, "a2h": a2h})
    expected = {
        "temperature": {"high_warning"},
        "supply_voltage": set(),
        "tx_bias": {"high_alarm", "high_warning"},
        "tx_power": {"low_alarm", "low_warning"},
        "rx_power": {"low_warning"},
    }
    assert result.keys() == expected.keys()
    for name, bounds in result.items():
        assert {key for key, tripped in bounds.items() if tripped} == (
            set() if disabled else expected[name]
        ), name


def test_evaluate_sff8472_thresholds_refuses_uncalibrated_module():
    with pytest.raises(ValueError, match="calibration"):
        evaluate_sff8472_thresholds({"a0h": bytes(256), "a2h": bytes(256)})


@pytest.mark.parametrize(
    ("offset", "bits"),
    [
        (72, 0x7FC00000),  # c4 = qNaN
        (56, 0x7F800000),  # c0 = +Inf
        (56, 0xFF800000),  # c0 = -Inf
    ],
)
def test_evaluate_sff8472_thresholds_rejects_non_finite_rx_coefficients(offset, bits):
    import struct

    base = FIXTURES / "sff-8472-thresholds"
    a0h = _read(base / "external-calibration.a0h.bin")
    a2h = bytearray(_read(base / "external-calibration.a2h.bin"))
    struct.pack_into(">I", a2h, offset, bits)
    with pytest.raises(ValueError, match="non-finite"):
        evaluate_sff8472_thresholds({"a0h": a0h, "a2h": bytes(a2h)})


def test_evaluate_sff8472_thresholds_internal_ignores_unused_rx_coefficients():
    base = FIXTURES / "sff-8472-thresholds"
    a0h = bytearray(_read(base / "external-calibration.a0h.bin"))
    a0h[92] = 0x20  # internal calibration
    a2h = bytearray(_read(base / "external-calibration.a2h.bin"))
    a2h[56:76] = b"\xff" * 20
    result = evaluate_sff8472_thresholds({"a0h": bytes(a0h), "a2h": bytes(a2h)})
    assert "rx_power" in result


@pytest.mark.parametrize("c0", [1e20, 1e30])
def test_evaluate_sff8472_thresholds_large_rx_polynomial_parity(c0):
    import struct

    a0h = bytearray(256)
    a0h[92] = 0x10
    a2h = bytearray(256)
    struct.pack_into(">HHHH", a2h, 32, 65535, 1, 65535, 1)
    struct.pack_into(">f", a2h, 56, c0)

    struct.pack_into(">H", a2h, 104, 65534)
    below = evaluate_sff8472_thresholds({"a0h": bytes(a0h), "a2h": bytes(a2h)})
    assert _within_bounds(below["rx_power"])

    struct.pack_into(">H", a2h, 104, 65535)
    at_bound = evaluate_sff8472_thresholds({"a0h": bytes(a0h), "a2h": bytes(a2h)})
    assert at_bound["rx_power"] == {
        "high_alarm": True,
        "low_alarm": False,
        "high_warning": True,
        "low_warning": False,
    }


# --- SFF-8636 threshold evaluation ----------------------------------------


def _sff8636_pages(stem: str) -> dict[str, bytes]:
    return {
        "lower": _read(f"{FIXTURES}/sff-8636/{stem}.lower.bin"),
        "00h": _read(f"{FIXTURES}/sff-8636/{stem}.page-00h.bin"),
        "03h": _read(f"{FIXTURES}/sff-8636/{stem}.page-03h.bin"),
    }


def test_evaluate_sff8636_thresholds_rev_detected_fixture():
    # Rev 2.5 (Lower:1 = 0x07): temp 19.14 °C and vcc 3.2861 V within
    # bounds; every lane monitor (0.0001 mW / 0 mA) below its low bounds.
    result = evaluate_sff8636_thresholds(_sff8636_pages("finisar-ftlc9551repm-100g-sr4"))
    assert _within_bounds(result["temperature"])
    assert _within_bounds(result["supply_voltage"])
    for group in ("rx_power", "tx_bias", "tx_power"):
        for lane in result[group]:
            assert lane["low_alarm"] is True
            assert lane["low_warning"] is True
            assert lane["high_alarm"] is False
            assert lane["high_warning"] is False


def test_evaluate_sff8636_thresholds_union_path_fixture():
    # Union view (Lower:1 = 0x00): lane 2 tx power 0.9152 mW crosses the
    # 0.7943 mW high-warning bound only; everything else within bounds.
    result = evaluate_sff8636_thresholds(_sff8636_pages("finisar-ftl410qe3c-40g-sr4"))
    for i, lane in enumerate(result["tx_power"]):
        if i == 1:
            assert lane["high_warning"] is True
            assert lane["high_alarm"] is False
            assert lane["low_alarm"] is False
        else:
            assert _within_bounds(lane), i
    for group in ("rx_power", "tx_bias"):
        for lane in result[group]:
            assert _within_bounds(lane)


def test_evaluate_sff8636_thresholds_zero_sets_stay_within_bounds():
    result = evaluate_sff8636_thresholds(_sff8636_pages("synthetic-qsfp-dac-40g-passive-cu"))
    assert _within_bounds(result["temperature"])
    assert _within_bounds(result["supply_voltage"])
    for group in ("rx_power", "tx_bias", "tx_power"):
        for lane in result[group]:
            assert _within_bounds(lane)


def test_evaluate_sff8636_thresholds_requires_page03h():
    pages = {"lower": _read(f"{FIXTURES}/sff-8636/synthetic-qsfp-dac-40g-passive-cu.lower.bin")}
    with pytest.raises(ValueError, match="page03h"):
        evaluate_sff8636_thresholds(pages)
    with pytest.raises(ValueError, match="page03h"):
        evaluate_sff8636_thresholds({**pages, "03h": bytes(127)})
