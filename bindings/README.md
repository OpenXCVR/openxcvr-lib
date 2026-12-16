# Bindings

## Unified API

Use the same queries for transceiver identity, readings, health, and status
from [Rust](../docs/guides/quickstart.md), [Python](python/README.md),
[Go](go/README.md), [PHP](php/README.md), or [C](c/README.md). These bindings
share one implementation: Rust calls it directly, and the other four use
`openxcvr_unified`. C gets typed structures with matching free functions;
Python, Go, and PHP get typed results built from the same values.

Start with a [no-hardware quickstart](../docs/guides/quickstart.md) and use
an installed copy of the native library or build it from the checkout. The
language guides describe loading and ownership. See the
[API guide](../docs/guides/api-guide.md) and
[error catalog](../docs/error-catalog.md#unified-error-kinds) for the shared
contract.

## Generated decoders and page-map facades

Older decoders remain available and do not depend on the unified library.
TypeScript, Java, and C# use those decoders, not the unified API. The
[page-map facade contract](#consumer-facade-contract) below is separate from
`Xcvr` and applies only to the languages listed in that section.

## Regeneration

From the repository root:

```sh
tools/regen-all.sh                         # binding trio, all Markdown namespaces, and unified
tools/regen-all.sh sff-8472                 # one family
tools/regen-all.sh cmis sff-8636            # selected families, in this order
tools/regen-all.sh unified                 # only unified surfaces and the support matrix
```

[`tools/regen-all.sh`](../tools/regen-all.sh) accepts `cmis`, `sff-8636`,
`sff-8472`, `cmis-lt-1.0` (a companion without a Rust crate), and `unified`.
It runs `openxcvr-codegen` once with `generate --all` or `generate --spec-set`
(a comma-separated list when calling the CLI directly). Selecting any of the
three default families also refreshes their shared C volatility tables. Batch
generation uses repository-relative destinations and cannot be combined with
the single-target `--spec`, `--lang`, or `--out` flags. Invalid selections and
destination collisions fail before generation writes files. Rendering or
postprocessing failures do not roll back files already written.

The script then runs the existing formatting and, for family runs, refreshes
the TypeScript types derived from the OpenAPI document. Per-crate `cargo fmt`
can also format handwritten Rust source. The scripts resolve paths from their
own location, so they also work when called by absolute path from outside the
repository.

To regenerate only one binding, use [`tools/regen-c.sh`](../tools/regen-c.sh),
[`tools/regen-go.sh`](../tools/regen-go.sh), or [`tools/regen-php.sh`](../tools/regen-php.sh).
Each defaults to `cmis sff-8636 sff-8472` and accepts the same explicit spec
names as `regen-all.sh`. Family files go to `bindings/c/generated`,
`bindings/go/generated`, and `bindings/php/src/Generated`, respectively;
`unified` refreshes that language's unified surface instead.

This is a development regeneration convenience, not a qualification or
capability-admission receipt. Run it in a clean, isolated worktree and review
the complete working-state diff, including handwritten files; do not hand-edit
generated output or update goldens to hide unexpected drift. It does not replace
the project's separate qualification, native lifecycle or delivery gates.

## Surfaces

- [c/README.md](c/README.md) — C binding.
- [csharp/README.md](csharp/README.md) — C# binding.
- [go/README.md](go/README.md) — Go binding.
- [java/README.md](java/README.md) — Java binding.
- [openapi/README.md](openapi/README.md) — OpenAPI description (not a language facade).
- [php/README.md](php/README.md) — PHP binding.
- [python/README.md](python/README.md) — Python binding.
- [typescript/README.md](typescript/README.md) — TypeScript binding.

## Consumer facade contract

Python, Go, and TypeScript share the canonical page-map API below. C, C#,
Java, and PHP use separate entry points (see Remainder) and share the
SFF-8472 aggregate length contract. Generated page decoders stay underneath
these facades; do not call them as the cross-language API.

### Operations

| Operation | Python | Go | TypeScript |
| --- | --- | --- | --- |
| Decode a family | `decode_cmis`, `decode_sff8636`, `decode_sff8472` | `DecodeCmis`, `DecodeSff8636`, `DecodeSff8472` | `decodeCmis`, `decodeSff8636`, `decodeSff8472` |
| Decode an SFF capture without revision admission | `decode_sff8636_union_view`, `decode_sff8472_union_view` | `DecodeSff8636UnionView`, `DecodeSff8472UnionView` | `decodeSff8636UnionView`, `decodeSff8472UnionView` |
| Lane signal flags | `decode_sff8636_lane_signal_flags`, `decode_sff8472_lane_signal_flags` | `DecodeSff8636LaneSignalFlags`, `DecodeSff8472LaneSignalFlags` | `decodeSff8636LaneSignalFlags`, `decodeSff8472LaneSignalFlags` |
| Threshold decision | `evaluate_sff8636_thresholds`, `evaluate_sff8472_thresholds` | `EvaluateSff8636Thresholds`, `EvaluateSff8472Thresholds` | `evaluateSff8636Thresholds`, `evaluateSff8472Thresholds` |

CMIS lane status and VDM threshold quads stay inside `decode` when the
optional pages are supplied. There is no separate CMIS lane-flag or
threshold-evaluation entry point yet.

### Input shape

One page map. Canonical keys are the wire tags the Python facade already
uses. A missing key is an absent page. A present buffer, including an empty
one, is supplied and is never rewritten into absence. An unknown key fails
closed.

| Family | Required keys | Optional keys |
| --- | --- | --- |
| CMIS | `lower`, `00h` | `01h`, `11h`, `20h`–`27h`, `28h`–`2dh`, `2fh` (`2eh` is not a facade key) |
| SFF-8636 | `lower`, `00h` | `03h` (required by threshold evaluation, unread by decode) |
| SFF-8472 | `a0h`, `a2h` | none |

Go and TypeScript keep their typed page structs (`Pages`, `Sff8636Pages`,
`Sff8472Pages`, `CmisPages`). Build those structs from a canonical map with
`CmisPagesFromCanonical` / `Sff8636PagesFromCanonical` /
`Sff8472PagesFromCanonical` (Go) and `cmisPagesFromCanonical` /
`sff8636PagesFromCanonical` / `sff8472PagesFromCanonical` (TypeScript).
Python takes the map directly.

Optional-page rule: the facade does not invent a missing optional page.
SFF-8636 page `03h` is never zero-padded; a missing or short buffer is an
error, because a zero page would silently disable every threshold.
The SFF-8636 lane-signal helper still zero-pads a short `lower`; aggregate
SFF-8636 decode does not. A missing required key is an error from the
canonical adapter.

### Result and error shape

- Decode returns the shared JSON document with `decode_status` `ok`. A
  revision byte the Rust library refuses (including `0x00` and any CMIS byte
  outside the known revisions) is an error: Python raises `ValueError`, Go
  returns an error and a nil document, TypeScript throws `RangeError`. The
  accepted bytes are generated from the schemas and match
  `Rev::from_major_byte_cmis` and `Rev::from_compliance_byte_sff8636` /
  `_sff8472` for all 256 values. These three facades do not produce
  `rejected` documents.
- C, PHP, Java, and C# legacy CMIS decoders still admit by major revision.
  For an unrecognized major they emit `decode_status: "rejected"`,
  `rejection.reason: "unknown_major_revision: 0xNN"`, and
  `rejection.detail: "Lower memory byte 1 = 0xNN; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1)."`
  Here `NN` is the uppercase two-digit hex byte, not just the major nibble.
- In all seven legacy SFF-8472 aggregate bindings, each required page (lower
  memory `a0h` and diagnostics `a2h`) must have at least 128 bytes. A page
  below 128 bytes is refused; a page of 128–255 bytes is zero-padded to 256.
  Handling of pages of 256 bytes or more is unchanged. In C this length check
  is on file intake in `openxcvr_sff8472_pages_load`.
- The SFF union-view operations decode a capture whose revision byte is
  unspecified or unrecognized through every generated field, with the same
  result shape and no revision claim. CMIS has no union view.
- Lane flags return a list of records. `index` is **1-based**. Flags the
  revision does not model are absent, not `false`. SFF-8472 has no `tx_los`
  and no CDR-LOL fields. Rust [`LaneStatus::index`](../crates/openxcvr-core/src/types.rs)
  is **1-based** too, matching the binding JSON — the adapters, the goldens,
  and the facade all use the same lane basis.
- Threshold evaluation returns `high_alarm`, `low_alarm`, `high_warning`,
  `low_warning` booleans. An all-zero threshold set does not trip. Bounds are
  inclusive.
- A missing required page, a short page `03h`, an unknown canonical key, or
  SFF-8472 with neither calibration bit set is a language error that names
  the page or key (Python `ValueError`/`KeyError`, Go `error`, TypeScript
  `TypeError`/`RangeError`). It is not a successful document.

Runnable synthetic examples (no vendor captures):
`bindings/python/tests/test_consumer_synthetic_example.py`,
`bindings/go/consumer_synthetic_example_test.go`,
`bindings/typescript/tests/facade_signals.test.mjs`.

The Rust consumer test kit (`openxcvr_core::testkit`: `MockModule`,
`PageBuilder`, `assert_lanes`, `assert_close`) is for callers testing their
own `Module` code without hardware. It returns stored values only.

### Remainder

The C, Java, C#, and PHP aggregate JSON normalizers are separate from the
strict page-map facade. They admit CMIS by major revision (3, 4, or 5),
emit `decode_status: "rejected"` for other majors, and use `Unknown<n>` for
lane DPSM states when the reported minor is not in the revision catalog.
Their SFF decoders use the union view without exact revision admission.
Python, Go, TypeScript, and PHP use the generated SFF-8024 labels for
SFF-8636 `ext_spec_byte_192`. The C, Java, and C# JSON normalizers still use
narrow lookup tables: name code `0x02` and return `unknown` for other nonzero
codes. All seven return null for zero.

Entry points and helpers outside the canonical page-map API:

- **C** — `openxcvr_decode_cmis_json`, `openxcvr_decode_sff8636_json`,
  `openxcvr_decode_sff8472_json` take loaded structs and a status code plus
  an output buffer. No lane-flag or threshold-evaluation entry points, and
  no canonical page map. Its C-specific supplied-input SDK also provides
  generated CMIS behavior tables and field catalogs, plus volatility tables
  and catalog-based observation and planning. See the
  [C SDK surfaces](c/README.md#c-specific-supplied-input-surfaces).
- **C#** — `OpenXcvr.Decoder.DecodeCmis` / `DecodeSff8636` / `DecodeSff8472`
  take positional `byte[]` arguments. No lane-flag or threshold entry points.
- **Java** — `com.openxcvr.Openxcvr.decodeCmis` / `decodeSff8636` /
  `decodeSff8472` take positional `byte[]` arguments. No lane-flag or
  threshold entry points.
- **PHP** — `Openxcvr\OpenxcvrDecoder::decodeCmis(string $lower, string $page00h, string $page01h = '', string $page11h = '', array $vdmPages = [])`,
  `decodeSff8636(string $lower, string $page00h)`,
  `decodeSff8472(string $a0h, string $a2h)`. An empty `page01h` or `page11h`
  means that page is absent. No lane-flag or threshold entry points, and no
  canonical page map.
- **CMIS** — dedicated lane-flag and threshold-evaluation functions, in
  every language, including Python, Go, and TypeScript.

## See also

- [Consumer guide](../docs/consumer-guide.md)
- [Documentation map](../docs/README.md)
- [Glossary](../docs/glossary.md)
