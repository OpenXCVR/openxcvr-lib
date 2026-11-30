# Task cookbook

Use the unified `Xcvr` API for everyday reads. These recipes point to the
calls and examples you need without requiring you to identify the memory
layout first. Start with the [quickstart in your language](guides/quickstart.md)
if you want to try the sample before connecting a module.

## Unified recipes

| Task | Recipe |
| --- | --- |
| Open a capture or a live module | Pick the [open for your source](guides/api-guide.md#open-a-source), then use the same queries. For direct I2C, read the [startup acknowledgment rules](guides/concepts.md#reads-that-affect-a-module) before enabling `acknowledge_startup_interrupt`. |
| Show who made a module | Use `identity()` for the vendor name, part number, and serial number. The reported protocol revision is in `standard`, not the vendor's hardware revision. |
| Display readings and their limits | Use `readings()` for measurements and `health()` for threshold comparisons. Use `summary()` for identity, media, readings, health, and status together. Show absent values as unavailable rather than filling them with zero. See the [query example](guides/api-guide.md#choose-a-query). |
| Inspect status without consuming flags | Use `status()`, not `latched_flags()`. The latter may clear the flags on a live module. |
| Diagnose a missing value or failed open | Check a concept with `supports()` and match failures by [kind](error-catalog.md#unified-error-kinds). Do not implicitly retry or enable an option just to suppress an error. |

## Recipes

These are lower-level recipes for working with supplied pages, retained
family adapters, and pure decisions. Rust blocks in the linked recipes are
checked by `cargo test --doc -p openxcvr`. Where they also show Python, Go,
or TypeScript, they use the retained
[page-map facade](../bindings/README.md#consumer-facade-contract), not the
unified API. The [generated reference](reference/index.md) is the source
for per-field layouts.

| Recipe | Goal |
| --- | --- |
| [Identify family and revision](cookbook/identify-family-and-revision.md) | Route the SFF-8024 identifier and read the family's revision byte, without assuming a later revision. |
| [Read vendor and serial](cookbook/read-vendor-and-serial.md) | Read the vendor name, part, and serial from page 00h. The spec revision stays on the module handle; `VendorInfo.rev` is the vendor's hardware-revision string, not the spec revision. |
| [Decode VDM](cookbook/decode-vdm.md) | List advertised VDM instances, decode one sample by observable type, and read the threshold quad for that instance. Group count comes from Page 2Fh byte 128 bits 1:0 (`0` means group 1 only). An inactive descriptor slot is type `0` and is skipped. |
| [Evaluate a threshold](cookbook/evaluate-a-threshold.md) | Turn one measurement and one threshold set into alarm/warning booleans. Bounds are inclusive. A `None` / nil bound does not trip. |
| [Read lane flags](cookbook/read-lane-flags.md) | Read per-lane Rx LOS and Tx fault. This recipe uses SFF-8636 lower memory, which is the family the facade exposes as its own lane-flag call. CMIS lane flags are `CmisModule::lanes` (Page 11h) and, on the facade, the `lanes` array inside `decode_cmis` when key `11h` is present. |
| [Plan a state transition](cookbook/plan-a-state-transition.md) | Ask the generated CMIS module state machine for the edges from LowPwr to Ready. The plan is data. Nothing here reads or writes a module. |
| [Issue a typed CDB command](cookbook/issue-a-typed-cdb-command.md) | Send CMIS CDB 0100h (Get Firmware Information) as a typed command. The snippet's transport is the stand-in for the caller's bus: it records the Page 9Fh write and returns a scripted reply. The reply bytes are synthetic, not a module. |
| [Explain a revision-gated field](cookbook/explain-a-revision-gated-field.md) | When a read says a field is not exposed, ask the catalog whether that name exists at another revision. The report does not touch the module. |
| [Handle a decode or unsupported error](cookbook/handle-a-decode-or-unsupported-error.md) | Branch on the error variant. Messages are for logs. |
| [Test without hardware](cookbook/test-without-hardware.md) | Exercise code that takes a [`Module`](../crates/openxcvr-core/src/module.rs) without a bus. [`MockModule`](../crates/openxcvr-core/src/testkit.rs) returns only stored values. An accessor left unset is `ModuleError::Unsupported`, not a zero reading. |
