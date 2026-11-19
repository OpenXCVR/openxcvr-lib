# Consumer guide — using openxcvr-lib from your code

Use the unified `Xcvr` API to read a pluggable transceiver. Open a source,
then ask for identity, readings such as temperature, health, or status.
You do not need to know the module's standard or how its memory is laid
out. The result tells you which standard and revision were used.

## Read in this order

1. **Run a quickstart:** [Rust](guides/quickstart.md),
   [Python](guides/quickstart-python.md), [Go](guides/quickstart-go.md),
   [PHP](guides/quickstart-php.md), or [C](guides/quickstart-c.md).
   Start with the synthetic sample, then use the same queries on a live source.
2. **Choose a source and a query:** the [API guide](guides/api-guide.md) covers
   files, in-memory bytes, caller transports, and live Linux devices.
3. **Understand the result:** [concepts](guides/concepts.md) covers revisions
   and which reads can affect a live module. For failures, match the kind in
   the [error catalog](error-catalog.md), not the error message.

The [cookbook](cookbook.md) has task-specific recipes. The
[journey guides](README.md#do-a-task) cover whole integrations. Use the
[generated reference](reference/index.md) when you need to look up a
particular field or memory layout.

## Choose a library surface

| If you need to… | Use… |
| --- | --- |
| Read a module or a capture in Rust | Depend on `crates/openxcvr` by path and import `openxcvr::prelude::*`. The [installation guide](guides/installation.md) gives the dependency details. |
| Read a module or a capture in Python, Go, PHP, or C | Use the [unified bindings](../bindings/README.md). They use the same Rust core, compiled as `openxcvr_unified`. |
| Plan or decode with your own I/O loop in Rust | Use [`openxcvr::xcvr::pure`](../crates/openxcvr/src/xcvr/pure.rs). The caller owns device access, timing, scheduling, and caching. |
| Keep an existing integration or work directly with a family's memory map | Use the retained `Module` trait, `UnifiedModule`, family crates, or the [generated bindings](../bindings/README.md#surfaces). These are not alternate names for `Xcvr`. |

## Defaults worth keeping

- A unified open refuses unknown revisions unless you set
  `assume_nearest_revision` for that open. Keep the result's `standard`
  with the values, especially when `assumed` is true.
- `status()` and `summary()` do not clear latched flags. The I2C open option
  `acknowledge_startup_interrupt` separately permits the SFF-8636 startup
  acknowledgment, and is off by default. See the
  [read-effect rules](guides/concepts.md#reads-that-affect-a-module).
- Optional values can be absent. Check capabilities and treat an absent
  reading differently from a measured zero.

## Visiting catalog instances

`LaneSelection::All` and `OPENXCVR_LANE_ALL` enumerate standardized instances
in original index order. For a direct catalog scan (for example, by tag),
first check the row's revision window. Then use `CatalogRow::instance_indices`
in Rust, or test each index from `instances.first` through `instances.last`
with `openxcvr_catalog_has_instance` in C. Handle scalar rows separately.

The raw arrays and instance dimensions describe **physical coordinates**.
Their count includes reserved positions, and a selected index maps to array
slot `index - first`. SFF-8472 Rev 12.5a Table 12-6 is one
`rpm_latched_alarm` row and 16 raw decoded slots. Only `0..=7` and `12..=15`
are alarms; `8..=11` are reserved and `One` refuses them. `UpTo` limits the
original index (zero selects nothing), not the number of results. Reading
byte 175 still has a clear-on-read effect because its low four bits are
latched alarms. Rev 12.4 has no `rpm_latched_alarm` row in its revision window.

See also the [crate overview](../crates/openxcvr/README.md),
[fixture corpus](../tests/fixtures/README.md), and [versioning](versioning.md).
