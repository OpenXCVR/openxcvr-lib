import test from 'node:test';
import assert from 'node:assert/strict';
import { decodeCmis, decodeSff8472, decodeSff8472UnionView } from '../dist/index.js';

// Locks the post-0.3.0 CMIS revision refusal (strict RangeError, no
// decode_status "rejected") and the SFF-8472 128-byte floor on a0h and a2h.

function cmisPages(lowerLength, revisionByte) {
  const lower = new Uint8Array(lowerLength);
  if (revisionByte !== undefined && lowerLength > 1) {
    lower[1] = revisionByte;
  }
  return { lower, page00h: new Uint8Array(128) };
}

test('decodeCmis lower lengths 0, 1, and 127 throw RangeError before the revision check', () => {
  for (const length of [0, 1, 127]) {
    assert.throws(
      () => decodeCmis(cmisPages(length, 0xAA)),
      {
        name: 'RangeError',
        message: `lower must be at least 128 bytes, got ${length}`,
      },
    );
  }
});

test('decodeCmis unsupported revision bytes throw RangeError', () => {
  for (const byte of [0x05, 0xAA, 0xFE, 0x55]) {
    const hex = byte.toString(16).toUpperCase().padStart(2, '0');
    assert.throws(
      () => decodeCmis(cmisPages(128, byte)),
      {
        name: 'RangeError',
        message: `unsupported CMIS revision byte 0x${hex}`,
      },
    );
  }
});

test('decodeCmis admitted revision 0x50 succeeds', () => {
  const res = decodeCmis(cmisPages(128, 0x50));
  assert.equal(res.decode_status, 'ok');
  assert.equal(res.module.cmis_revision, '5.0');
});

function pageWithRevision(length) {
  const buf = new Uint8Array(length);
  buf[0] = 0x03;
  if (length > 12) buf[12] = 0x64;
  if (length > 94) buf[94] = 0x0A;
  if (length > 100) buf[100] = 0x5A;
  if (length > 200) buf[200] = 0xAB;
  if (length > 254) buf[254] = 0x11;
  return buf;
}

function zeroPad256(prefix) {
  const padded = new Uint8Array(256);
  padded.set(prefix);
  return padded;
}

const sffDecoders = [
  ['decodeSff8472', decodeSff8472],
  ['decodeSff8472UnionView', decodeSff8472UnionView],
];

for (const [name, decode] of sffDecoders) {
  test(`${name} rejects a0h and a2h independently below 128 bytes`, () => {
    const a0h = pageWithRevision(256);
    const a2h = pageWithRevision(256);
    for (const length of [0, 1, 127]) {
      assert.throws(
        () => decode({ a0h: new Uint8Array(length), a2h }),
        {
          name: 'RangeError',
          message: `a0h must be at least 128 bytes, got ${length}`,
        },
      );
      assert.throws(
        () => decode({ a0h, a2h: new Uint8Array(length) }),
        {
          name: 'RangeError',
          message: `a2h must be at least 128 bytes, got ${length}`,
        },
      );
    }
    // A supported revision byte inside a short page must still fail on length.
    const shortA0h = new Uint8Array(127);
    shortA0h[94] = 0x0A;
    assert.throws(
      () => decode({ a0h: shortA0h, a2h }),
      { name: 'RangeError', message: 'a0h must be at least 128 bytes, got 127' },
    );
  });

  test(`${name} keeps TypeError for null and non-Uint8Array pages`, () => {
    const a0h = pageWithRevision(256);
    const a2h = pageWithRevision(256);
    assert.throws(() => decode({ a0h: null, a2h }), TypeError);
    assert.throws(() => decode({ a0h, a2h: null }), TypeError);
    assert.throws(() => decode({ a0h: [1, 2, 3], a2h }), TypeError);
    assert.throws(() => decode({ a0h, a2h: 'page' }), TypeError);
  });

  test(`${name} accepts 128 and 255 bytes equal to an explicit zero-padded 256-byte buffer`, () => {
    for (const length of [128, 255]) {
      const shortA0h = pageWithRevision(length);
      const shortA2h = pageWithRevision(length);
      const paddedA0h = zeroPad256(shortA0h);
      const paddedA2h = zeroPad256(shortA2h);
      assert.equal(paddedA0h.length, 256);
      assert.equal(paddedA0h[255], 0);
      assert.equal(paddedA2h[255], 0);

      const fromShort = decode({ a0h: shortA0h, a2h: shortA2h });
      const fromPadded = decode({ a0h: paddedA0h, a2h: paddedA2h });
      assert.equal(fromShort.decode_status, 'ok');
      assert.deepStrictEqual(fromShort, fromPadded);

      // Each page is padded on its own; the other page is already 256 bytes.
      assert.deepStrictEqual(
        decode({ a0h: shortA0h, a2h: paddedA2h }),
        decode({ a0h: paddedA0h, a2h: paddedA2h }),
      );
      assert.deepStrictEqual(
        decode({ a0h: paddedA0h, a2h: shortA2h }),
        decode({ a0h: paddedA0h, a2h: paddedA2h }),
      );
    }
  });

  test(`${name} accepts 256 bytes and a 300-byte control`, () => {
    const a0h = pageWithRevision(256);
    const a2h = pageWithRevision(256);
    const exact = decode({ a0h, a2h });
    assert.equal(exact.decode_status, 'ok');

    const longA0h = new Uint8Array(300);
    const longA2h = new Uint8Array(300);
    longA0h.set(a0h);
    longA2h.set(a2h);
    longA0h[299] = 0xFF;
    longA2h[280] = 0xEE;
    const longResult = decode({ a0h: longA0h, a2h: longA2h });
    assert.equal(longResult.decode_status, 'ok');
    assert.deepStrictEqual(longResult, exact);
  });
}
