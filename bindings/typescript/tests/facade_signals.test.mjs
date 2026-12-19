// Consumer example: synthetic canonical pages, no hardware, fed to the
// public facade. Requires `npm run build` first (npm test does that).
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  decodeSff8472LaneSignalFlags,
  decodeSff8636LaneSignalFlags,
  evaluateSff8472Thresholds,
  evaluateSff8636Thresholds,
  sff8472PagesFromCanonical,
  sff8636PagesFromCanonical,
} from "../dist/index.js";

function syntheticSff8636Lower() {
  const page = new Uint8Array(128);
  page[1] = 0x07;
  page[3] = 0x11;
  page[86] = 0x01;
  page[22] = 0x02;
  page[23] = 0x00;
  return page;
}

function syntheticSff8636Page03h() {
  const page = new Uint8Array(128);
  page.set([0x01, 0x00, 0xff, 0x00, 0x00, 0x80, 0xff, 0x80], 0);
  return page;
}

test("synthetic SFF-8636 canonical pages drive lane flags and thresholds", () => {
  const pages = sff8636PagesFromCanonical({
    lower: syntheticSff8636Lower(),
    "00h": new Uint8Array(128),
    "03h": syntheticSff8636Page03h(),
  });
  const lanes = decodeSff8636LaneSignalFlags(pages);
  assert.equal(lanes.length, 4);
  assert.equal(lanes[0].index, 1);
  assert.equal(lanes[0].rx_los, true);
  assert.equal(lanes[0].tx_los, true);
  assert.equal(lanes[0].tx_disable, true);
  assert.equal(lanes[0].tx_fault, false);
  assert.equal(lanes[0].tx_adaptive_eq_fault, false);
  assert.equal(lanes[1].rx_los, false);

  const evaluated = evaluateSff8636Thresholds(pages);
  assert.deepEqual(evaluated.temperature, {
    high_alarm: true,
    low_alarm: false,
    high_warning: true,
    low_warning: false,
  });
  assert.deepEqual(evaluated.supply_voltage, {
    high_alarm: false,
    low_alarm: false,
    high_warning: false,
    low_warning: false,
  });
});

test("canonical SFF-8636 map fails closed on a missing or unknown key", () => {
  assert.throws(
    () => sff8636PagesFromCanonical({ "00h": new Uint8Array(128) }),
    /lower/,
  );
  assert.throws(
    () =>
      sff8636PagesFromCanonical({
        lower: syntheticSff8636Lower(),
        "00h": new Uint8Array(128),
        "99h": new Uint8Array([1]),
      }),
    /99h/,
  );
  const pages = sff8636PagesFromCanonical({
    lower: syntheticSff8636Lower(),
    "00h": new Uint8Array(128),
  });
  assert.equal(pages.page03h, undefined);
  assert.throws(() => evaluateSff8636Thresholds(pages), /page03h/);
});

test("synthetic SFF-8472 lane flags omit unmodeled adaptive EQ", () => {
  const a0h = new Uint8Array(256);
  a0h[92] = 0x20;
  a0h[94] = 0x01;
  const a2h = new Uint8Array(256);
  a2h[110] = 0x02;
  a2h[118] = 0x10;
  const pages = sff8472PagesFromCanonical({ a0h, a2h });
  const lanes = decodeSff8472LaneSignalFlags(pages);
  assert.deepEqual(lanes, [{ index: 1, rx_los: true, tx_disable: false, tx_fault: false }]);
  for (const [revision, modeled] of [[0x08, false], [0x09, true], [0x0a, true]]) {
    a0h[94] = revision;
    const [lane] = decodeSff8472LaneSignalFlags(sff8472PagesFromCanonical({ a0h, a2h }));
    assert.equal(lane.tx_adaptive_eq_fault, modeled ? true : undefined);
  }
});

test("SFF-8472 external calibration applies to threshold words", () => {
  // The same synthetic pages feed the unified Rust health test.
  const dir = new URL("../../../tests/fixtures/sff-8472-thresholds/", import.meta.url);
  const a0h = readFileSync(new URL("external-calibration.a0h.bin", dir));
  const a2h = readFileSync(new URL("external-calibration.a2h.bin", dir));
  const expected = {
    temperature: ["high_warning"],
    supply_voltage: [],
    tx_bias: ["high_alarm", "high_warning"],
    tx_power: ["low_alarm", "low_warning"],
    rx_power: ["low_warning"],
  };
  for (const disabled of [false, true]) {
    if (disabled) a2h.fill(0, 0, 40);
    const result = evaluateSff8472Thresholds({ a0h, a2h });
    assert.deepEqual(Object.keys(result).sort(), Object.keys(expected).sort());
    for (const [monitor, bounds] of Object.entries(result)) {
      const tripped = Object.keys(bounds).filter((key) => bounds[key]);
      assert.deepEqual(tripped, disabled ? [] : expected[monitor], monitor);
    }
  }
});

test("SFF-8472 external calibration rejects non-finite RX coefficients and matches f64 parity", () => {
  const dir = new URL("../../../tests/fixtures/sff-8472-thresholds/", import.meta.url);
  const baseA0 = readFileSync(new URL("external-calibration.a0h.bin", dir));
  const baseA2 = readFileSync(new URL("external-calibration.a2h.bin", dir));

  for (const [offset, bits] of [
    [72, 0x7fc00000], // c4 = qNaN
    [56, 0x7f800000], // c0 = +Inf
    [56, 0xff800000], // c0 = -Inf
  ]) {
    const a2h = new Uint8Array(baseA2);
    new DataView(a2h.buffer, a2h.byteOffset, a2h.byteLength).setUint32(offset, bits, false);
    assert.throws(() => evaluateSff8472Thresholds({ a0h: baseA0, a2h }), /non-finite/);
  }

  // Internal calibration ignores unused A2h:56-75 bytes even if 0xFF.
  const intA0 = new Uint8Array(baseA0);
  intA0[92] = 0x20;
  const intA2 = new Uint8Array(baseA2);
  intA2.fill(0xff, 56, 76);
  assert.ok(evaluateSff8472Thresholds({ a0h: intA0, a2h: intA2 }).rx_power);

  // Large finite coefficients match Rust, Go, and Python f64 comparisons.
  for (const c0 of [1e20, 1e30]) {
    const a0h = new Uint8Array(256);
    a0h[92] = 0x10;
    const a2h = new Uint8Array(256);
    const view = new DataView(a2h.buffer, a2h.byteOffset, a2h.byteLength);
    [65535, 1, 65535, 1].forEach((word, i) => view.setUint16(32 + i * 2, word, false));
    view.setFloat32(56, c0, false);

    view.setUint16(104, 65534, false);
    assert.deepEqual(evaluateSff8472Thresholds({ a0h, a2h }).rx_power, {
      high_alarm: false,
      low_alarm: false,
      high_warning: false,
      low_warning: false,
    });

    view.setUint16(104, 65535, false);
    assert.deepEqual(evaluateSff8472Thresholds({ a0h, a2h }).rx_power, {
      high_alarm: true,
      low_alarm: false,
      high_warning: true,
      low_warning: false,
    });
  }
});
