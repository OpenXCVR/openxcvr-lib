import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import test from 'node:test';
import * as api from '../dist/index.js';

const maxU64 = (1n << 64n) - 1n;

test('CMIS Page 14h preserves unsigned 64-bit counters as bigint', () => {
  const page = new Uint8Array(128);
  const view = new DataView(page.buffer);
  const errors = [0n, (1n << 53n) + 1n, 1n << 63n, maxU64];
  const totals = [0x0102030405060708n, 1n << 53n, (1n << 63n) + 1n, maxU64 - 1n];
  for (let lane = 0; lane < errors.length; lane++) {
    view.setBigUint64(64 + lane * 16, errors[lane], true);
    view.setBigUint64(72 + lane * 16, totals[lane], true);
  }
  const result = api.decodeCmisPage14hDiagnosticsResults(page);
  assert.deepEqual(result.hostSideErrorCountLane14, errors);
  assert.deepEqual(result.hostSideTotalBitsCountLane14, totals);
});

test('the package exports every generated page and enum module', async () => {
  for (const subdir of ['', 'enums/']) {
    const directory = new URL('../dist/generated/' + subdir, import.meta.url);
    for (const file of readdirSync(directory).filter(name => name.endsWith('.js'))) {
      const generated = await import(new URL(file, directory));
      for (const [symbol, value] of Object.entries(generated)) {
        assert.strictEqual(api[symbol], value, subdir + file + ": " + symbol);
      }
    }
  }
});

test('SFF-8636 resolves a non-SR4 extended compliance code', () => {
  const lower = new Uint8Array(128);
  const page00h = new Uint8Array(128);
  lower[1] = 0x0A;
  page00h[64] = 0x03;
  assert.deepEqual(api.decodeSff8636({ lower, page00h }).compliance.ext_spec_byte_192,
    { name: 'base_100g_lr4_or_25g_lr', raw: '0x03' });
});
