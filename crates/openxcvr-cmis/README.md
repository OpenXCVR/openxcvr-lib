# openxcvr-cmis

The CMIS family adapter: generated page decoders plus `CmisModule`, CDB commands, VDM, and the generated module and data-path state machines. It depends only on `openxcvr-core`.

Most consumers depend on the [`openxcvr`](../openxcvr/README.md) crate, which re-exports this one; depend on this crate directly only when you need it alone. Its `Xcvr` handle, not `CmisModule`, is the front door for reading a module.

Part of the `openxcvr-lib` workspace. See the [library README](../../README.md) for context on the four overlapping standards (CMIS, SFF-8636, SFF-8472, SFF-8024).

## Coverage

Revisions: `CmisModule::new` and `CmisModule::from_bytes` read lower-memory byte 1 once and accept CMIS 3.0, 4.0 and 5.0–5.4; any other value is a `DetectError`, never an assumed revision. The detected revision is frozen for the life of the handle (`detected_rev`).

Generated decoders: `src/generated/` holds the page decoders, enums and state-machine tables generated from `schemas/cmis` (regenerated with `tools/regen-rust.sh cmis`, never edited by hand), plus revision-specialised readers for a subset of pages under `src/generated/v3_0` … `v5_4`. The pages, including the banked pages and the CDB message and EPL pages, are listed in the [CMIS generated reference](../../docs/reference/cmis/index.md). A generated decoder decodes the bytes it is given; it is not evidence that a given module or acquisition path is qualified.

Banked pages (10h–16h, 18h–19h, 1Ch–1Dh, 20h–2Fh) remain deferred at the typed `Module` level, except bank-0 Page 11h, which `CmisMmapTransport::with_page_11h` (or `CmisModule::with_page_11h`) attaches to feed the per-lane `lanes`/`flags` views. CDB commands (page 9Fh + A0h–AFh) are implemented: the framing wrapper (`Cdb`, `CdbOp`) lives in `adapter`, the externally driven operations in `managed_cdb`, and the pages and command definitions in `schemas/cmis/` (`page-9fh-cdb-message.yaml`, `page-a0h`–`page-afh-cdb-epl-segment-*.yaml`, `cdb-commands/`).

What the `Module` implementation on `CmisModule` reads, through the caller's transport and on each call:

| `Module` method | Source |
| --- | --- |
| `identifier`, `temperature_celsius`, `supply_voltage_v` | Lower memory |
| `vendor_info` | Upper Page 00h (identity fields only) |
| `lanes` | Lower memory, bank 0 Page 11h, and Page 01h for the Tx bias scaling factor. A flat-memory module returns `ModuleError::Unsupported`. |
| `flags` | Lower memory and bank 0 Page 11h. A flat-memory module returns `ModuleError::Unsupported`. |
| `lane_count` | Lower memory: 8 for a paged module, `ModuleError::Unsupported` for a flat-memory module |
| `checksums` | Nothing: CMIS has no identity-byte checksum, so the status is empty |
| `applications`, `module_state` | Not implemented on this handle; both return `ModuleError::Unsupported` |

Other pages are reached through the typed operations, not through `Module`: `CmisModule::cdb_send` sends a typed CDB command (Page 9Fh) and refuses a command newer than the detected revision before any I/O; `ops` holds the transport-level CDB and VDM operations (Pages 20h–2Fh).

`CmisMmapTransport::from_files` serves offline decodes from seven captured files: lower memory and Pages 00h–05h, 128 bytes each; `with_page_11h` attaches a bank 0 Page 11h. No committed CMIS capture under `tests/fixtures/cmis/` includes Pages 03h–05h, so the committed captures open through `CmisModule::from_bytes` or the unified handle instead.

## Pure daemon planning

`read_planning::CmisReadPlanner::for_revision` binds the delivered CMIS 4.0 or
5.3 passive footprint. `vendor_programming::plan_vendor_programming` provides a
narrow CMIS 4.0 password → identity → checksum → verify plan, not general RO-field
write permission. A refused step is a typed error; the caller decides whether to
retry. Page 00h bytes 128–222 and bootstrap byte 2 are the qualified 4.0 read;
bytes 223–255 are not admitted, and 5.3 read authority is unchanged.

The bounded pure `readiness::Cmis4Readiness` helper adds only CMIS 4.0 byte-3
readiness, with mandatory caller policy. It is not full Readiness/Power and it
does not wait for the module.

### Prerequisite-I/O receipts

`prerequisite_receipt::receipt_json_for_revision` is available without optional
features. It emits the CMIS 4.0 or 5.3 receipt as JSON without a `serde_json`
dependency; public grant and plan types still implement `serde::Serialize`.

The checkout-based CLI is opt-in. To emit a CMIS 4.0 draft (omit
`--cmis-revision` for 5.3), supply the consumer's library and connector pins:

```sh
cargo run -q -p openxcvr-cmis --features receipt-cli --bin cmis-prerequisite-receipt -- \
    --cmis-revision 4.0 --library-revision <library-oid> --connector-revision <connector-oid>
```

Without `--review-reference`, the CLI emits an undelivered draft. A delivered
receipt requires a non-blank `--review-reference` and a clean checkout whose
`HEAD` matches `--library-revision`. `readiness::readiness_begin` / `readiness_step`
apply the same bounded rules to CMIS 3.0–5.4; the caller stores the returned
`CmisReadinessState` and supplies it back with each observation.

## Quick start

> **Note:** `CmisModule` and `CmisMmapTransport` are the crate's current types, both re-exported from the crate root.

Two tested recipes show this crate's handle without hardware:

- [Read vendor and serial](../../docs/cookbook/read-vendor-and-serial.md) builds a synthetic CMIS 5.2 image, opens it with `CmisModule::from_bytes`, and reads `vendor_info` and `detected_rev`.
- [Issue a typed CDB command](../../docs/cookbook/issue-a-typed-cdb-command.md) builds `CmisModule::new` over a scripted transport and sends CDB 0100h with `cdb_send`.

`cargo test -p openxcvr --doc` compiles and runs both. They import `openxcvr::prelude::*` for `Module`; a consumer of this crate alone imports `openxcvr_core::module::Module` instead. The [API guide](../../docs/guides/api-guide.md#memory-map-constructors) covers the file-backed constructors and their page requirements.

## See also

- [`openxcvr` crate](../openxcvr/README.md): the facade most consumers use
- [Architecture](../../docs/architecture.md): how the crates fit together
- [Documentation map](../../docs/README.md)
- [Glossary](../../docs/glossary.md)

## License

MIT; see [LICENSE](../../LICENSE).
