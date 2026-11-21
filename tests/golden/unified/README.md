# Unified canonical-JSON goldens

Canonical reference output of the Rust unified core, one file per fixture and
per area (spec §9, [Parity]). Every wrapper — Python, Go, PHP and C — opens the
same fixture and must reproduce these exact bytes from its **typed** result
(see [Correctness](#correctness-vs-parity) below). These files are generated
output: they are never edited to make a test pass.

## Corpus rule

The corpus follows [`tests/fixtures/`](../../fixtures/) as it grows; nothing is
hand-listed. For each capture stem, the Rust core opens it through
`open_path` and emits:

| Fixture condition | Golden | Name |
|---|---|---|
| Strict open succeeds | one canonical area JSON per implemented area | `<family>/<stem>.identity.json` |
| SFF compliance byte `0x00` (unspecified) | identity JSON of the opt-in open (`assume_nearest_revision`, `assumed: true`) | `<family>/<stem>.identity.json` |
| Refused strict open (e.g. the anomalous CMIS `0x05` byte) | canonical JSON of the typed error | `<family>/<stem>.open-error.json` |

Today that is 43 identity results (five of them — four SFF-8636 captures and
the SFF-8472 passive DAC — decoded only under the explicit opt-in) plus one
refused open, `cmis/fboss-cmis-anomalous-qsfpdd-400g-cr8`, whose typed error is
`unknown_revision` with the core's message. Re-derive the counts with
`ls tests/golden/unified/*/*.identity.json | wc -l` rather than trusting this
paragraph. SFF-8472 byte `5` is the defined 11.0 revision, not an anomaly; the
open result, not the byte value, decides the row.

Only `identity` exists today (the M1 slice); when an area gains concepts, its
goldens appear as `<stem>.<area>.json` beside these, with no file moves.

The bytes are `openxcvr::xcvr::json::area` / `json::error` output: RFC 8785
canonical JSON, keys sorted by UTF-16 code units, no whitespace, absent members
omitted (never `null`).

## Regenerate and check

```sh
tools/regen-unified-goldens.sh          # regenerate from the Rust core, then verify
tools/regen-unified-goldens.sh --check  # read-only: fail on missing, extra or stale goldens
```

Both run `cargo test -p openxcvr --test unified_goldens`. The writer sets
`OPENXCVR_UNIFIED_GOLDENS=write`. `--check` is read-only even when that
variable is already exported: it removes nothing. The check fails on a golden
that matches no fixture (extra), a fixture with no golden (missing) and any
byte difference (stale). The writer prunes only regular files whose names end
in `.identity.json` or `.open-error.json` inside the per-family directory;
any other entry is refused and left in place. The equality gate
`tools/check-regen-equality.sh` regenerates this corpus too, so a committed
golden cannot drift from the core.

## How each language compares

A wrapper's parity test opens the same capture (strict, or with the explicit
opt-in for the SFF unspecified `0x00` stems), takes the **typed** identity (or
typed error), serializes that typed value back to canonical JSON with the
language's own serializer, and compares bytes:

- Python — `bindings/python/tests/test_unified_parity.py`
  (`canonical_json(result.to_json())`)
- Go — `bindings/go/unified/parity_test.go` (`CanonicalJSON`)
- PHP — `bindings/php/tests/UnifiedParityTest.php`
  (`CanonicalJson::encode($result->toJson())`)
- C — `bindings/c/tests/unified_parity.c`: the C ABI returns typed structs, so
  the test carries a serializer over the returned fields of
  `openxcvr_unified_identity` / `openxcvr_unified_error`.

No wrapper compares a pass-through of the core's JSON: a wrapper that drops,
renames or reinterprets a member fails here.

## Counts above 2^53

Canonical JSON (RFC 8785) numbers are binary64. The wire spelling
`1152921504606847000` denotes exactly 2^60 (`1152921504606846976`), not the
integer formed by those digits. Rust `json::concept` encodes a synthetic
`Value::Count(1 << 60)` — carried on the count-typed concept `date_code.year`,
not read from a module — as that spelling. Python, Go and PHP decode it on
their public paths and re-encode the same spelling. A non-canonical literal
such as `9007199254740993` (2^53+1, which binary64 cannot represent) is
rejected, never silently rounded.

Rust `Value::Count` and Go `uint64` also bound the value. The greatest uint64
that is an exact binary64 integer is `18446744073709549568`, spelled
`18446744073709550000` (the vector in `bindings/go/unified/unified_test.go`).
The next binary64 integer is 2^64 (`18446744073709551616`, spelling
`18446744073709552000`). It is a binary64 integer and it does not fit in
uint64, so the int path refuses both that wire text and that parsed integer.
`uint64_t` does not hold every binary64 integer.

PHP's native integer is signed and stops at `PHP_INT_MAX` (below 2^63).
`Decode::count` rejects a count at or above that limit as `invalid_data` and
never as a float. 2^60 fits in PHP; the greatest uint64 below 2^64 does not.
That is the language's signed limit, not a different wire encoding.

The C ABI has no JSON decode for this value. The private Rust test in
`bindings/c/unified-ffi/src/tests.rs` passes the same synthetic
`Value::Count(1 << 60)` through the production `leaf` function and the
generated `identity.set` used by `openxcvr_unified_read_identity`, and reads
`1152921504606846976` back from the `repr(C)` `date_code.year`. The C consumer
test checks only the public declaration of that member: it is a `uint64_t`
eight bytes wide and stores `1 << 60` exactly. Those two checks are an ABI
projection and a header-width check, not an end-to-end read of a module. The
corpus identity fixtures still carry no count above 2^53; the C fixture loop
compares those captures through the real public ABI.

## Correctness vs parity

This corpus proves the wrappers agree with the core, not that the core is
right. Core values are checked against independent sources by
`crates/openxcvr/tests/unified_correctness.rs`, and the family goldens under
[`tests/golden/`](../README.md) remain the independent cross-binding contracts
for the family decoders. Neither is rebased against this corpus.
