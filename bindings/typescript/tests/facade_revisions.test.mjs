import fs from 'node:fs';
import test from 'node:test';
import assert from 'node:assert/strict';
import { decodeCmis, decodeSff8636, decodeSff8472 } from '../dist/index.js';

// Produced exclusively by the Rust Rev constructors.
const rustAcceptance = JSON.parse(fs.readFileSync(
  new URL('../../../tests/fixtures/facade-revision-acceptance.json', import.meta.url), 'utf8'
));

for (const [family, decode, primary, offset, secondary, size] of [
  ['cmis', decodeCmis, 'lower', 1, 'page00h', 128],
  ['sff-8636', decodeSff8636, 'lower', 1, 'page00h', 128],
  ['sff-8472', decodeSff8472, 'a0h', 94, 'a2h', 256],
]) {
  test(`${family} facade revision acceptance against Rust`, () => {
    const expected = rustAcceptance[family];
    assert.equal(expected.length, 256);
    const mismatches = [];
    for (let byte = 0; byte < 256; byte++) {
      const page = new Uint8Array(size);
      page[offset] = byte;
      const hex = '0x' + byte.toString(16).toUpperCase().padStart(2, '0');
      let actual;
      try {
        actual = decode({ [primary]: page, [secondary]: new Uint8Array(size) }).decode_status;
      } catch (error) {
        actual = error instanceof RangeError && error.message.includes(`revision byte ${hex}`)
          ? 'revision error' : `${error.name}: ${error.message}`;
      }
      const want = expected[byte] ? 'ok' : 'revision error';
      if (actual !== want) mismatches.push(`${hex}: got ${actual}, want ${want}`);
    }
    assert.deepEqual(mismatches, []);
  });
}
