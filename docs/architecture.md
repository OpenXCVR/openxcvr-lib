# Architecture

How openxcvr-lib is put together: what is authored, what is generated, how the
crates depend on each other, and which rules the design enforces. For the
consumer's view of the same model read [concepts](guides/concepts.md) first;
terms are defined in the [glossary](glossary.md).

## One source, many surfaces

```text
schemas/*.yaml                      authored, reviewed against the standard
      │
      ▼
openxcvr-codegen                    parser → IR → validator → emitters
      │
      ├─► crates/*/src/generated    Rust decoders, catalogs, state machines
      ├─► bindings/<lang>/generated C, C#, Go, Java, OpenAPI, PHP, Python, TypeScript
      └─► docs/reference/           per-spec, per-page, per-enum Markdown
```

The [schemas](../schemas/README.md) are the only place a field's offset, type,
revision window or meaning is written down. Every emitter consumes the same
intermediate representation, the same include and template expansion, and the
same revision resolver, so a Rust decoder, a Python decoder and a reference
page start from the same answer. Sharing the input does not make the outputs
agree on its own: an emitter can be wrong, and the hand-written adapters and
binding facades sit on top of the generated code. Agreement is checked, not
assumed.

Generated output is committed. `tools/check-regen-equality.sh` regenerates it
and fails when the committed copy differs, which is how "the generated surface
never disagrees with its schema" is enforced rather than hoped for. Decode
fidelity across languages is checked separately, by the golden comparisons
and the cross-language jobs that [testing](testing.md#ci-and-defect-sensitivity)
describes.

## Crate layering

```text
openxcvr                 front door: Xcvr handle, prelude, catalogs, planning, UnifiedModule
├── openxcvr-cmis        CMIS adapter: pages, CDB, VDM, state machines
├── openxcvr-sff8636     SFF-8636 adapter
├── openxcvr-sff8472     SFF-8472 adapter
├── openxcvr-transports  bus contract, paged windows, HID, i2c-dev, classification
└── openxcvr-core        traits, revisions, errors, catalogs, FSM runtime, test kit

openxcvr-codegen         build-time generator; depends on openxcvr-core only
bindings/c/unified-ffi   openxcvr_unified static/shared interface; also backs C rich records
```

Dependencies point downward only. Each family adapter depends on
`openxcvr-core` and nothing else in the workspace, so a family can be used
alone. `openxcvr` re-exports what a consumer needs
(`openxcvr::core`, `openxcvr::classify`, the three adapter types), which is why one
path dependency is enough.

| Crate | Owns |
| --- | --- |
| [`openxcvr-core`](../crates/openxcvr-core/README.md) | The `Module` and `Transport` traits, `Rev`, the error surface, the schema-derived field catalog, the revision report, threshold evaluation, the state-machine runtime, and the test kit. |
| [`openxcvr-cmis`](../crates/openxcvr-cmis/README.md), [`openxcvr-sff8636`](../crates/openxcvr-sff8636/README.md), [`openxcvr-sff8472`](../crates/openxcvr-sff8472/README.md) | One family each: generated decoders plus the hand-written adapter that implements `Module` over a `Transport`. |
| [`openxcvr-transports`](../crates/openxcvr-transports/README.md) | Synchronous transport building blocks and transport error classification. Device protocols stay in the adapters. |
| [`openxcvr`](../crates/openxcvr/README.md) | The unified `Xcvr` handle and its caller-owned `Step` and pure counterparts, the prelude, the supplied-input planning modules, and the retained detection and `UnifiedModule` layer. |
| [`openxcvr-codegen`](../crates/openxcvr-codegen/README.md) | The generator binary and its emitters. Never linked into a consumer. |

Inside `openxcvr`, each module has one job:

| Module | Job |
| --- | --- |
| `xcvr` | The unified `Xcvr` handle and its opens, `Step` for caller-performed reads, the pure planners and decoders in `xcvr::pure`, control plans and procedure steppers. |
| `unified` | Identifier routing, revision detection, and the retained `UnifiedModule` handle. |
| `prelude` | Re-exports for consumers. Adds no behaviour. |
| `catalog` | One facade over the per-family generated field catalogs. |
| `live` | Layout discovery a caller directs, with a pure supplied-input companion. |
| `observation` | Basic observations decoded from a byte snapshot the caller supplies. |
| `rich` | CMIS application records decoded from supplied pages, re-exported from `openxcvr-cmis`. No I/O. |
| `raw`, `raw_write` | Pure preflight and execution plans for raw access. No I/O. |
| `programming` | Pure preflight for vendor-password admission. |

## Runtime model

Two traits sit underneath everything. A [`Transport`](../crates/openxcvr-core/src/transport.rs)
reads and writes module memory; the caller supplies it, or a capture or a
bundled Linux transport stands in for it. A
[`Module`](../crates/openxcvr-core/src/module.rs) answers spec-agnostic
questions (identity, lanes, flags) and is implemented once per family.

The front door is the [`Xcvr`](../crates/openxcvr/src/xcvr/handle.rs) handle:

1. **Open.** An `open_*` call (`open_path`, `open_bytes`, `open_eeprom`,
   `open_i2c`, `open_kmod`, `open_transport`) reads the identifier byte,
   routes it to a family and reads that family's revision byte. The result
   is a `Standard`: family, reported byte, decoded revision and whether the
   revision was assumed. An unknown identifier is refused; an unknown
   revision is refused unless the open sets `assume_nearest_revision`. With
   that option, a newer CMIS minor uses the newest known minor of the same
   major (for example, `0x31` → 3.0 and `0x41` → 4.0). An unknown minor that
   is not newer is refused. A nonzero CMIS major below the earliest known
   major uses the earliest known revision (3.0 for `0x10` or `0x20`).
   CMIS major zero or above the known range uses the newest known revision
   (5.4 for `0x00`, `0x05`, or `0x60`). An unknown SFF compliance byte uses
   the newest known revision of its family.
2. **Query.** `identity`, `readings`, `health`, `status`, `summary` and the
   named-field and raw-page reads plan the bytes the answer needs from the
   generated unified tables and catalogs for that `Standard`, read them
   from the source when called, and decode them. Every result carries the
   `Standard`. A query does not write and keeps no cache between calls.

Callers that own acquisition use the same planning without a source. A
`Step`, from `Step::open` or a handle's `begin_*` methods, returns each read
it needs and takes the caller's bytes. `xcvr::pure` plans and decodes over a
caller-owned snapshot that carries the module generation and cache epoch;
it holds no transport, clock or cache. A control plan lists the writes and
confirmations for the caller to perform, and the procedure steppers
(`plan_select_application`, `plan_firmware_update`, `plan_diagnostics`)
return the next read, write or wait as a `StepAction`; the caller executes
them. The older supplied-input functions in `observation`,
`catalog` and `live` follow the same split: they return byte ranges, the
caller reads them, and they decode exactly those bytes.

The retained `Module` layer predates the handle and stays for existing
integrations and family-specific work:

1. **Route.** `dispatch_identifier` maps the SFF-8024 identifier byte to a
   family. Routing is not revision admission.
2. **Detect.** `detect` reads the family's revision byte and returns
   `Detected { kind, rev }`, or an error. No revision is assumed.
3. **Open and read.** `UnifiedModule` wraps the family adapter. Its methods
   read through the transport when called and decode with the generated
   tables for the detected revision. The SFF memory-map constructors
   `open_sff8472_mmap` and `open_sff8636_mmap` skip detection and decode
   through the union of generated fields; `detected_rev()` is then `None`.
   These constructors are deprecated in favor of the fail-closed open paths.

## Rules the design enforces

These are checked, not aspirational.

- **Schemas are the source.** Generated files are never edited by hand;
  regeneration equality is a test.
- **Fail closed.** An unknown identifier, an unknown revision or an
  unspecified compliance code is an error. The only fallback is the unified
  open's opt-in `assume_nearest_revision`, which marks its result as
  assumed. The retained detection entry points have no fallback at all.
- **Parse and decide, never act.** No routine opens a device, retries, sleeps,
  keeps a resident cache or schedules I/O on its own initiative. Live module
  authority belongs to the caller. The bundled transports are caller-directed
  mechanisms: the `linux-i2c` transport opens the device path it is given, and
  its page-select hold and post-write acknowledge poll sleep for a bounded
  interval, only when the caller constructs and calls it.
- **A golden is never bent to pass a test.** Golden outputs under
  [`tests/golden/`](../tests/golden/README.md) are the evidence of decode
  fidelity. A failing comparison is investigated, not regenerated away.
- **Documentation is checked.** `tools/check-docs.py` validates links,
  anchors and reachability. The Rust blocks of the pages listed in
  `crates/openxcvr/src/doc_snippets.rs` are compiled by
  `cargo test --doc -p openxcvr`, and run unless marked `no_run`; see
  [contributing](contributing.md).

## Known seams

Stated so that a reader does not mistake them for intent:

- Linux I2C access exists in two crates: a page-blind transport in
  `openxcvr-core` behind the `linux-i2c` feature, and the i2c-dev bus in
  `openxcvr-transports`.
- Observation decoding is split between `openxcvr-core` and `openxcvr`, with
  near-identical module descriptions.
- `docs/` holds user documentation, the generated reference and design
  notes side by side; the [documentation map](README.md) separates them.
  Project records are not kept here; they live in the
  [openxcvr hub](https://github.com/OpenXCVR/openxcvr).
