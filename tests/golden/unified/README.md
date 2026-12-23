# Unified canonical-JSON goldens

Canonical reference output of the Rust unified core, one file per fixture and
per area plus a summary, representative low-level and control results, and
caller-driven procedure action sequences (spec §9, [Parity]). Every wrapper — Python, Go, PHP and C — opens the
same fixture and must reproduce these exact bytes from its **typed** result
(see [Correctness](#correctness-vs-parity) below). These files are generated
output: they are never edited to make a test pass.

## Corpus rule

The corpus follows [`tests/fixtures/`](../../fixtures/) as it grows. For each capture stem, the Rust core opens it through
`open_path` and emits:

| Fixture condition | Golden | Name |
|---|---|---|
| Strict open succeeds | one canonical JSON result for each area and for summary | `<family>/<stem>.identity.json`, `.media.json`, `.readings.json`, `.health.json`, `.status.json`, `.latched_flags.json`, `.monitoring.json`, `.firmware.json` and `.summary.json` |
| SFF compliance byte `0x00` (unspecified) | all area results from the opt-in open (`assume_nearest_revision`, `assumed: true`) | same eight area files and `.summary.json` |
| Refused strict open (e.g. the anomalous CMIS `0x05` byte) | canonical JSON of the typed error; no area or summary result | `<family>/<stem>.open-error.json` |

Today 44 captures yield 43 outcomes for each of identity, media, readings, health, status, latched flags, monitoring, firmware and summary, plus one refused
open, `cmis/fboss-cmis-anomalous-qsfpdd-400g-cr8`, whose typed error is
`unknown_revision` with the core's message. Five successful captures (four
SFF-8636 captures and the SFF-8472 passive DAC) require explicit opt-in.
SFF-8472 byte `5` is the defined 11.0 revision, not an anomaly; the open
result, not the byte value, decides the row.

The media result covers `connector`, `wavelength_nm`, `max_power_w`, nested
`reach` (`cable_additional`, `om3`), `media_type`, `power_class`,
`media_technology`, `wavelength_tolerance_nm` and the four CDR support flags, with the result's revision
provenance. Fixture parity checks what the captures report, including absent
members; it does not imply that every member has a supplied example. For
example, the passive DAC reports `reach.cable_additional: 0`, but no current
capture reports `reach.om3`.

For classic CMIS, `media.applications` is an ordered array of paired interface
records. It is present only when the terminator or the established layout bound
is supplied. For example, `fboss-cmis-4-0-osfp-2x400g-dr4` reports three records
followed by `FFh` at lower byte 98; its list is complete without Page 01h.
Undefined interface names and implicit lane counts are omitted, not given dummy
values. CMIS 5.3/5.4 also publish complete normalized lists when the advertised
mode calls for them and the required bytes are supplied.

SFF entries are single compliance declarations, not CMIS host/media pairs.
Each retains its table and either the wire byte and bit or the raw code, and a
published name when assigned. A complete capture with no assigned flags or
nonzero code has an empty list; missing required bytes and unqualified
editions do not have a list. Qualified editions are SFF-8472 11.0, 12.3, 12.4,
and 12.5a, and SFF-8636 2.11 and 2.12. The Finisar SFF-8472 10.2 captures and the
SFF-8636 capture reporting the 2.5–2.7 group still lack matching historical
application-table evidence; current tables are not substituted for theirs.

`readings` contains module temperature (°C) and input supply voltage (V),
plus TX optical power (dBm), RX optical power (dBm) and TX bias (mA) on lane 1
for qualified SFF-8472 Rev 12.3, 12.4 and 12.5a captures. Exactly zero calibrated optical power is
`{"no_power":true}` as the lane value, distinct from finite 0 dBm. A fixture
without a supported or supplied reading has a typed area error in `.readings.json`,
not a successful object with zero measurements. The Rust corpus check covers
this area. The wrapper fixture loops compare identity, media, status, latched flags, monitoring and firmware; the
Go, PHP and C loops also compare health.

`health` contains each admitted reading’s four physical bounds and computed
verdict, with `tripped_bound` only when a bound trips. Unsupported or
unsupplied monitors have no health record; a capture with no available health
records has a typed area error in `.health.json`.

The status and latched-flag goldens record their own outcomes. `status()`
returns the passive status fields that can be read without changing module
state and omits clear-on-read lane flags (absent, never `false`). When a
capture advertises only clear-on-read status flags and no passive status
fields, `status()` yields `state_changing_read` even on a capture; only
`latched_flags()` returns those captured flag values. Latched reading outcomes
omit flags not advertised or not supplied. The SFF-8472 diagnostic alarm flags
are not guaranteed to clear on read and are not consumed by either call.
SFF-8636 startup byte 2 is not a status source. An out-of-edition data-path
encoding (e.g. CMIS 3.0 code 5) is `invalid_data`.

`summary()` shares one set of passive observations across identity, media, readings,
health and status; it never calls `latched_flags()`. Each present child is the complete,
byte-identical standalone area object, with its own matching `standard`. An unsupported
area is omitted; any other area error is the summary's outcome. For example, a passive
copper cable has no readings or health child, all-latched status produces
`state_changing_read`, and a reserved data-path code produces `invalid_data`.
`unified_no_zero` walks capabilities and the committed area and summary goldens,
including nested record members, to make sure unsupported concepts are absent.

The low-level parity cases add six outcomes (`.field.json`, `.field_clearing.json`,
`.raw_page.json`, `.raw_page_clearing.json`, `.family.json`, `.family_clearing.json`)
for one capture in each family. CMIS 5.3 (`fboss-cmis-5-3-osfp-800g-zr-bias-reserved`)
uses `module_state_changed_flag` and `lower`; SFF-8636 2.12
(`synthetic-sff8636-rev2-12`) uses `data_not_ready` and `lower`; SFF-8472 12.5
(`synthetic-sff8472-rev12-5`) uses `vendor_name` and `a2h`. The outcomes include
passive refusals, clearing reads, wire bytes, write-only masks, page omission
metadata, and `not_supplied` for an incomplete window, not zero-filled bytes.
Page sets keep the full catalog result; decoder adapters supply only the present
bank-zero windows their existing family decoder accepts.

Page 14h diagnostics do not add capture goldens. A capture can contain a selector
byte and its window, but does not establish that the caller performed the selector
write and waited for the window to settle. The independent Rust tests and the
scripted procedure parity cases drive `plan_diagnostics` with selector-specific
responses.

The bytes are `openxcvr::xcvr::json::area` / `json::summary` / `json::error` output: RFC 8785
canonical JSON, keys sorted by UTF-16 code units, no whitespace. Absent fields
are omitted. A supplied enum with a source name but no unified classification
is present as `{"name":"…","unified":null}`.

`monitoring` contains the passive CMIS VDM descriptor list, X16 samples and
thresholds; it does not contain latched flags. An incomplete active set is
`not_supplied`, not a partial observable list. `firmware` contains the passive
register results, including CMIS 5.4 bank versions when the management page
and banks are advertised. The capture goldens do not run CDB commands;
independently constructed completed CMIS 5.3 replies are tested by `unified_correctness`.

### Caller-driven procedures

`cmis/stepper.<procedure>.<scenario>.json` is a canonical JSON array of actions,
including the final outcome or failure. Firmware update, application selection,
and diagnostics each have a success and a named failure; diagnostics also has a
caller-reported I/O fault. The four binding suites drive an in-memory CMIS image
using the same [script inputs](../../fixtures/unified-steppers/). In each script,
`set <page> <offset> <hex>` initializes bytes before the first `on`; the `set`
rows after `on <page> <offset> <hex>` apply only when that exact, ordered write
occurs. Addresses are decimal and data is hexadecimal. The tests supply elapsed
time, simulate reset after the firmware reboot wait, and inject failures without
hardware, a clock or a retry loop. These scripts are inputs, not action transcripts.

The procedure carrier uses nanosecond wait bounds (`max_ns` is absent when
unbounded), lowercase hexadecimal write bytes and decimal-string diagnostics
counts so arbitrary `u64` counter values survive JSON without rounding. C
compares the ABI's canonical action strings, while Python, Go and PHP re-encode
the decoded actions. None of the bindings executes an action.

## Regenerate and check

```sh
tools/regen-unified-goldens.sh          # regenerate from the Rust core, then verify
tools/regen-unified-goldens.sh --check  # read-only: fail on missing, extra or stale goldens
```

Both run `cargo test -p openxcvr --test unified_goldens`. The writer sets
`OPENXCVR_UNIFIED_GOLDENS=write`. `--check` is read-only even when that
variable is already exported: it removes nothing. The check fails on a golden
that matches no fixture (extra), a fixture with no golden (missing) and any
byte difference (stale). The goldens are written on Linux. A dBm value comes from
the `log10` of the platform, whose last digit may differ elsewhere, so on another
platform a number may differ by 1e-12. The writer prunes only regular files whose names end
in `.identity.json`, `.media.json`, `.readings.json`, `.health.json`, `.status.json`,
`.latched_flags.json`, `.monitoring.json`, `.firmware.json`, `.summary.json`,
`.open-error.json`, one of the six low-level suffixes above, an exact control
filename below, or a `stepper.*.json` filename inside the per-family
directory; any other entry is refused and left in place. The equality gate
`tools/check-regen-equality.sh` regenerates this corpus too, so a committed
golden cannot drift from the core.

## How each language compares

Each wrapper discovers capture stems from `tests/fixtures`, not from the
available goldens. It opens each capture (strict, or with the explicit opt-in
for the SFF unspecified `0x00` stems), takes the **typed** area value
(or the typed open error), also queries typed summary, and compares each independently serialized result
byte for byte. A missing golden fails rather than skipping the fixture:

- Python — `bindings/python/tests/test_unified_parity.py` and
  `bindings/python/tests/test_unified_identity.py`
  (`canonical_json(result.to_json())`)
- Go — `bindings/go/unified/parity_test.go` (`CanonicalJSON`)
- PHP — `bindings/php/tests/UnifiedParityTest.php`
  (`CanonicalJson::encode($result->toJson())`)
- C — `bindings/c/tests/unified_parity.c` serializes the typed
  `openxcvr_unified_identity`, `openxcvr_unified_media`, `openxcvr_unified_health`,
  `openxcvr_unified_status`, `openxcvr_unified_latched_flags`, `openxcvr_unified_monitoring`,
  `openxcvr_unified_firmware`, `openxcvr_unified_summary` (including nested readings)
  and `openxcvr_unified_error` structs. Media presence tags, enum discriminants
  (including `NONE`), names, nested reach, ordered applications and revision provenance all affect
  the compared bytes. The test formats media quantities from the returned
  `double` at the shortest tested precision that round-trips exactly, with
  exponential notation for the small VDM thresholds. It uses neither a lossy
  fixed precision nor numeric text copied from the golden.

For read areas, all wrappers compare typed results, not only a pass-through of
the core's JSON. C also checks the `read_vdm_json` and `read_firmware_json`
entry points.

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

Control plans are not read areas. Task 32 validates their wire coordinates,
write order, passive acquisition and confirmation masks against synthetic
memory in `crates/openxcvr/tests/unified_controls.rs`, independently of the
schema tables. The generated support matrix records control bindings, not
whether a current module state permits a single-exchange procedure.

## Control plans

Each family has three synthetic outcomes: `control.tx_disable.json`,
`control.low_power.json`, and `control.reset.json`. CMIS exercises all lanes
across two banks; SFF-8636 exercises one lane and reset of the software
power override. SFF-8472 exercises Tx disable at the A2 transport address and
refuses low power and reset. The canonical plan records the concept, standard,
ordered writes (with lowercase hex payloads), and ordered confirmation reads
(with masks and expected values). Refusals use the canonical error shape.

Rust generates these files. C compares the public plan's canonical JSON;
Python, Go and PHP compare their typed result re-encoded to canonical JSON.
All five test confirmation with unchanged and expected readback and forbid
transport writes during planning. The JSON is descriptive: confirmation uses
an owned plan with its acquisition evidence, not a reconstructed JSON object.
