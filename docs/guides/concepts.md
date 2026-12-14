# Concepts

What openxcvr-lib does, which spec families the unified handle covers, and
which reads can affect a live module. Try the [quickstart](quickstart.md)
first. For the calls and their types, see the [API guide](api-guide.md).

## What the library does

The unified [`Xcvr`](../../crates/openxcvr/src/xcvr/handle.rs) handle answers
questions such as who made the module and how hot it is. A query reads
from the source you opened: a capture, a live Linux device, or your own
transport. The library does not open devices, retry transfers, arm timers,
or maintain a resident cache on its own initiative.

Pure routines return decisions: a revision, a decoded value, a threshold
evaluation, a field-availability report, or a plan of which ranges to read.
Acting on a live module — admission, clocks, scheduling, cache storage,
epochs — belongs to the caller. For a managed module that caller is
the process that owns the modules.

The schemas under [`schemas/`](../../schemas/README.md) are the source of
those decisions. Generated Rust, bindings, and the
[schema reference](../reference/index.md) are output. Do not hand-edit
generated pages to change a field's meaning.

## Spec families

Three families share one `Xcvr` surface. SFF-8024 is the identifier registry used to route them; it is not
itself a module variant.

| Family | Modules the dispatcher routes here | Revision byte the library trusts |
| --- | --- | --- |
| CMIS | QSFP-DD (0x18) and OSFP (0x19) for every byte 1, plus pure-CMIS identifiers (DSFP 0x1B and 0x1E–0x25) | Lower memory byte 1, packed BCD (`0x52` is 5.2). Known: `0x30`, `0x40`, `0x50`–`0x54`. |
| SFF-8636 | QSFP+ / QSFP28 (0x0C, 0x0D, 0x11, 0x17) | Lower memory byte 1, SFF-8636 Table 6-4. `0x00` (unspecified) is refused by default. |
| SFF-8472 | SFP / SFP+ / SFP28 (identifier 0x02 or 0x03), addresses A0h and A2h | A0h byte 94, Table 8-8. `0x00` (unspecified) is refused by default. |

`dispatch_identifier` only chooses the family. It does not admit the
revision, and byte 1 does not affect routing for any identifier.
QSFP-DD (`0x18`) and OSFP (`0x19`) are CMIS whatever byte 1 says
(SFF-8024 Rev 4.14 Table 3-1 names CMIS as their only management
interface). A QSFP-DD whose byte 1 is `0x00` is routed to CMIS, and
opening it with default options fails because `0x00` is not a known CMIS
revision.

The generated reference also renders namespaces the unified handle does
not open as their own family: C-CMIS, ELSFP, CMIS-LT, CMIS-VCS.
[`family_catalog`](../../crates/openxcvr/src/catalog.rs) returns `None`
for `Family::CCmis` and `Family::Elsfp`. There is no field-availability
report for them, and the library will not invent one.

## Detect, then open

The unified open reads the identifier and revision for you. You do not need
to call `detect` first. Choose an open by source; see the
[API guide](api-guide.md#open-a-source).

### Retained Rust adapters

[`detect`](../../crates/openxcvr/src/unified.rs) reads byte 0 (SFF-8024
identifier) and the family's revision byte, and returns `Detected { kind, rev }`.
It holds no state; the transport stays yours.

[`UnifiedModule`](../../crates/openxcvr/src/unified.rs) is then built in
one of three ways:

- **Detect-once.** `open_auto_mmap`, CMIS `open_cmis_mmap` / `CmisModule::new`,
  or `Sff8472Module::open` / `Sff8636Module::open`. Later reads use the
  revision those constructors proved. `detected_rev()` is `Some`.
- **Rev-agnostic memory map.** `open_sff8472_mmap` and `open_sff8636_mmap`
  call the family's `new`, not `open`. They decode through the union of
  generated fields. `detected_rev()` is `None`.
- **Custom.** `open_custom` boxes any [`Module`](../../crates/openxcvr-core/src/module.rs)
  you built over your own transport. `detected_rev()` reports the inner
  adapter's revision when the adapter provides one.

## Revision handling

With default options, the unified API refuses unknown identifiers with
`unknown_identifier`, and unknown or unspecified revisions with
`unknown_revision`. The revision error names the reported byte and the known
revisions. Only the revision decision is configurable.

Set `assume_nearest_revision` on an individual open to allow these fallbacks:

- A newer CMIS minor in a known major uses the newest supported minor of
  that major (`0x31` → 3.0, `0x41` → 4.0). An unrecognized minor that is not
  newer is still refused.
- A nonzero CMIS major below the earliest known major uses the earliest
  supported revision (`0x10` and `0x20` → 3.0).
- CMIS major zero or above the known range uses the newest supported CMIS
  revision (`0x00`, `0x05`, and `0x60` → 5.4).
- An unknown SFF compliance byte uses the newest supported revision of its
  family, including when the byte is unspecified or reserved.

Keep the `standard` record with whatever you display or store. It has the
family, the reported revision byte, the decoded revision, and `assumed`.
`assumed` is true when a fallback was used; a known revision is decoded as
reported even when the option is on. The option does not change `detect`,
the family constructors that detect a revision, or the catalog. A
`revision_report` still needs a detected revision.

## Reads that affect a module

Use `status()` for passive status and `health()` for threshold verdicts
calculated from readings, not the module's latched alarms. `summary()`
includes neither a latched-flags read nor a startup acknowledgment.
`latched_flags()` is an explicit request to read flags that may clear on a
live module. A passive request that would touch a state-changing byte can
fail with `state_changing_read` before that read. A failed clearing call can
still have affected the module.

`open_i2c` needs lower-memory byte 2 to discover which memory is accessible.
On SFF-8636, reading it acknowledges the startup interrupt. The per-open
option `acknowledge_startup_interrupt` is **off by default**; without it,
the open refuses with `state_changing_read` before reading byte 2. With it,
the open reads byte 2 once and does not read bytes 3–21 during discovery. If
the module reports that its data is not ready, the open returns `not_ready`
and no handle. An error after that read warns that acknowledgment may have
occurred. The option permits no other read and does not carry into queries.
CMIS 3.0 reads byte 2 during I2C open without the option.

## Decisions, not actions

[`evaluate`](../../crates/openxcvr-core/src/threshold.rs) turns one
measurement and a threshold set into alarm/warning booleans. It does not
read a module and it does not clear a latched flag.
[`field_availability`](../../crates/openxcvr-core/src/revision_report.rs)
classifies schema field names at a revision you pass; it does not open a
bus. Read plans in `openxcvr::observation` (see the
[crate README](../../crates/openxcvr/README.md)) list ranges and refusals.
The caller performs the I/O. The C binding mirrors the basic-observation
plan pair as `openxcvr_basic_read_prelude` and
`openxcvr_basic_read_remaining`
([C binding](../../bindings/c/README.md)).

Transport backends are mechanisms. The bus contract forbids them from
retrying internally, because a retried write could be applied twice.
[`openxcvr::classify`](../../crates/openxcvr-transports/src/classify.rs)
only says whether resubmitting is safe.

## Where the schema reference fits

[docs/reference/index.md](../reference/index.md) is generated from the
same schemas as the decoders. Use it for page layout, enum labels, and
which revision a field applies to. Use `revision_report` or
`field_availability` when the program needs that answer for the revision
it just detected. A name the schema never declared is absent from the
report (`field` returns `None`). A name that exists only at other
revisions stays in the report as gated.

## Where next

[Quickstart](quickstart.md), then the [API guide](api-guide.md). Failures
and remedies: [error handling](error-handling.md) and the
[error catalog](../error-catalog.md).
