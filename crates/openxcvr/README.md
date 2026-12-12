# openxcvr

The Rust front door of openxcvr-lib. Its `Xcvr` handle reads the identity,
media, readings, health and status of CMIS, SFF-8636 and SFF-8472
transceivers from captures, supplied bytes or caller-directed live sources,
and every result names the standard and revision it was decoded under.

Part of the openxcvr-lib workspace; the [repository README](../../README.md)
lists the supported families and revisions.

## Quick start

Import the prelude and open a source. Opening reads the identifier and the
revision byte; an unknown identifier is refused, and so is an unknown
revision unless that open sets `assume_nearest_revision`. This example opens
synthetic bytes, so it needs no file and no hardware:

```rust
use openxcvr::prelude::*;

fn main() -> Result<(), XcvrError> {
    // Synthetic CMIS 5.2 bytes: lower memory and the Page 00h vendor name.
    let mut lower = [0u8; 128];
    lower[0] = 0x18; // SFF-8024 identifier: QSFP-DD, managed by CMIS
    lower[1] = 0x52; // CMIS revision 5.2
    let mut page_00h = [0u8; 128];
    page_00h[1..17].copy_from_slice(b"OPENXCVR        ");
    let pages = [("lower", &lower[..]), ("page-00h", &page_00h[..])];

    let mut module = open_bytes(Bytes::Pages(&pages), OpenOptions::default())?;
    assert_eq!(module.standard().decoded_revision, Rev::CMIS_5_2);
    let identity = module.identity()?;
    assert_eq!(identity.vendor_name.as_deref(), Some("OPENXCVR"));
    Ok(())
}
```

The [Rust quickstart](../../docs/guides/quickstart.md) builds a complete
program against the committed synthetic sample and shows how to switch it to
a capture or a live Linux module. The [API guide](../../docs/guides/api-guide.md#open-a-source)
lists every open (`open_path`, `open_bytes`, `open_eeprom`, `open_i2c`,
`open_kmod`, `open_transport`) and [which query](../../docs/guides/api-guide.md#choose-a-query)
answers which question.

### Zero-setup first run

No fixture checkout path and no hardware: the [`zero-setup`
example](examples/zero-setup.rs) embeds the synthetic CMIS 5.2 sample and
prints its vendor identity through the retained `CmisModule` adapter, so it
runs from any working directory:

```sh
cargo run -p openxcvr --example zero-setup
```

## Choose a surface

The crate has three surfaces. All of them decode with code generated from
the same schemas, but they are separate APIs, not alternate names for one
another, and their revision handling differs as each guide states. The
[consumer guide](../../docs/consumer-guide.md#choose-a-library-surface) says
when to use each.

| Surface | What it is | Who performs I/O |
| --- | --- | --- |
| `Xcvr` (`openxcvr::prelude`, `openxcvr::xcvr`) | The unified handle: `identity`, `media`, `readings`, `health`, `status`, `summary`, named fields and raw pages, each answered in the unified vocabulary with its `Standard`. | The handle reads its source when a query is called. It never writes and keeps no cache. |
| Caller-owned acquisition | `Step` (`Step::open` and the handle's `begin_*` methods), the pure [`openxcvr::xcvr::pure`](src/xcvr/pure.rs) planners and decoders over a caller-owned `Snapshot`, the control plans (`plan_tx_disable`, `plan_low_power`, `plan_reset`) and the procedure steppers (`plan_select_application`, `plan_firmware_update`, `plan_diagnostics`). | The caller. The library returns the reads, writes and waits; the caller performs them, supplies the results and decides what happens after a failure. |
| Retained `Module` layer | The `Module` trait, `UnifiedModule` and the family adapters `CmisModule`, `Sff8636Module` and `Sff8472Module`. | The adapter reads through the `Transport` it was built over, when a method is called. |

### Retained `Module` layer

Use `UnifiedModule` when an existing integration needs one `Module` surface
across the families, or a family adapter when it needs that family's own
methods. The crate root re-exports `Module`, `UnifiedModule`, `SpecKind`,
`dispatch_identifier` and the three adapter types. The constructors, which
of them detect a revision and the custom-transport path are in the API
guide's [memory-map constructors](../../docs/guides/api-guide.md#memory-map-constructors)
and [custom transport](../../docs/guides/api-guide.md#custom-transport)
sections.

#### Fixture-backed example

##### Repository root precondition

The fixture paths used below (`tests/fixtures/...`) are relative to the **repository root**
(`openxcvr-lib/`). When running code or tests from subdirectories (such as `crates/openxcvr/`),
the relative fixture paths will fail to resolve unless adjusted or passed as explicit arguments.

##### Running the example

A runnable example is provided in [`examples/quickstart.rs`](examples/quickstart.rs).

From the **repository root**, run with default fixture paths:

```sh
cargo run -p openxcvr --example quickstart
```

From any directory, pass fixture paths explicitly via command-line arguments:

```sh
cargo run -p openxcvr --example quickstart -- <path/to/a0h.bin> <path/to/a2h.bin>
```

##### Example code

```rust,no_run
use openxcvr::{dispatch_identifier, Module, SpecKind, UnifiedModule};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Note: paths are relative to the repository root
    let sff8472 = UnifiedModule::open_sff8472_mmap(
        "tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a0h.bin",
        "tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a2h.bin",
    )?;

    let sff8636 = UnifiedModule::open_sff8636_mmap(
        "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.lower.bin",
        "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-00h.bin",
        "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-01h.bin",
        "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-02h.bin",
        "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-03h.bin",
    )?;

    for module in [&sff8472, &sff8636] {
        let vendor = module.vendor_info()?;
        println!("vendor: {}", vendor.name);
    }

    assert_eq!(dispatch_identifier(0x03, 0x00)?, SpecKind::Sff8472);
    assert_eq!(dispatch_identifier(0x11, 0x00)?, SpecKind::Sff8636);
    assert_eq!(dispatch_identifier(0x18, 0x50)?, SpecKind::Cmis);
    Ok(())
}
```

`open_sff8472_mmap` and `open_sff8636_mmap` do not detect a revision, so
`detected_rev()` is `None` on both modules above. `UnifiedModule` also
exposes spec-specific enum variants for callers that need to match on the
concrete adapter after dispatch. CMIS is supported through `open_cmis_mmap`,
which needs lower memory plus Pages 00h–05h; no committed CMIS capture
includes Pages 03h–05h, so this example uses the two SFF fixture sets and the
CMIS paths use `CmisModule::from_bytes` instead.

## Supplied-input runtime support

Callers that own acquisition themselves — a daemon, a cache owner, a rig
that batches reads — use the supplied-input surface: pure functions that
plan byte ranges, and decodes that take supplied bytes.
`observation::observe_basic` with `basic_read_prelude` /
`basic_read_remaining` serves the basic monitor set; `catalog::resolve`
with `field_read_plan` / `field_read_prelude` / `field_read_remaining`
and `observe_fields` serves arbitrary catalog-resolved fields;
`live::cmis_identity_layout` / `decode_cmis_identity_supplied` /
`decode_identifier_supplied` serves identity, CMIS 3.0–5.3 (evidence:
[CMIS 4 runtime support](docs/cmis4-runtime-support.md); supplied-byte
decodes qualify no hardware).

Each integration path is a journey guide, with that path's limits
stated on the page:
[offline analysis](../../docs/guides/offline-analysis.md),
[live monitoring](../../docs/guides/live-monitoring.md) or
[managed operations](../../docs/guides/managed-operations.md).

## CMIS 5.3 capability meanings

`capability_meanings::cmis53_capability_meaning` is a pure optional projection
for exactly `banks_supported` and `tx_input_clocking_capabilities`. Supply the
catalog-resolved `FieldEntry`, its `FieldObservation` and the extracted raw
code; only exact CMIS 5.3, Valid, agreeing two-bit raw observations receive a
schema-generated name, revision and library applicability note. The returned
view borrows the unchanged source and retains the entry/range. It neither
acquires bytes nor authorizes selectors. Existing numeric page fields and
CMIS 4.0 ModuleState behavior are unchanged.

## Known limits

- The unified handle opens CMIS, SFF-8636 and SFF-8472 only. C-CMIS, ELSFP,
  CMIS-LT and CMIS-VCS appear in the
  [generated reference](../../docs/reference/index.md), but no open accepts them.
- Decoding a revision from the schemas, or from supplied bytes, does not
  qualify any particular hardware.
- Each journey guide states its own limits:
  [offline analysis](../../docs/guides/offline-analysis.md#limits-today),
  [live monitoring](../../docs/guides/live-monitoring.md#limits-today) and
  [managed operations](../../docs/guides/managed-operations.md#limits-today).

## License

MIT; see [LICENSE](../../LICENSE).
