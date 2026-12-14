import test from 'node:test';
import assert from 'node:assert/strict';
import { decodePageA2hDiagnosticsBase } from '../dist/generated/page_a2h_diagnostics_base.js';

test('SFF-8472 A2h bitmaps preserve all bytes without reading adjacent data', () => {
  // A nonzero byteOffset also makes sure the generated DataView reads this page.
  const buf = new Uint8Array(260).subarray(4);
  buf.set([0x01, 0x02, 0x83, 0x04, 0x05, 0x06, 0xAA, 0xBB], 60);
  buf.set([0x80, 0x00, 0x00, 0x01], 71);
  const page = decodePageA2hDiagnosticsBase(buf);
  assert.equal(page.signalIntegrityControlAdvertisement, 0x010283040506);
  assert.equal(page.enhancedControlRegisters, 0x80000001);
});
