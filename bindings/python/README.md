# openxcvr Python bindings

## Unified API

Start with [`openxcvr.unified`](openxcvr/unified.py) for captures and live
modules. The [Python quickstart](../../docs/guides/quickstart-python.md)
builds and loads the shared library and reads the synthetic sample. The
binding loads native code only on a unified open, not on `import openxcvr`
or when using the page decoders below.

Native library search order:

1. If `OPENXCVR_UNIFIED_LIBRARY` is set, try only that file. Use an absolute
   path, or a path relative to the process's current directory. An empty,
   missing, or unusable override raises `LibraryNotFoundError`; there is no
   fallback. Unset it to enable discovery again.
2. Try `<installed openxcvr package>/_native/<filename>`; it is an optional
   location to install the native library, not a library bundled by default.
3. Use the platform loader. On Linux and other Unix hosts (except macOS),
   try `ctypes.util.find_library("openxcvr_unified")` if it yields an absolute
   path or a soname, then `libopenxcvr_unified.so` by name (e.g. via
   `LD_LIBRARY_PATH`). On macOS, try `@rpath/libopenxcvr_unified.dylib` and
   then that filename in `/usr/local/lib` and `/usr/lib`; `dyld` also honors
   applicable launch-time settings such as `DYLD_LIBRARY_PATH`. On Windows,
   try `openxcvr_unified.dll` with ctypes' default DLL search flags, then
   try that filename in absolute `PATH` entries in order.

The package does not search the current working directory or build the
library. Use absolute directories in any OS loader configuration. On macOS,
a file candidate is rejected if `dyld` maps a different file, so remove
conflicting `DYLD_LIBRARY_PATH` settings when using an explicit override.
A failed Python load can be retried after correcting the setup.

Use `open_path`, `open_bytes`, or on Linux `open_eeprom` to obtain an `Xcvr`.
Use a `with` block or call `close()` when finished. Results are typed data
classes. Match `XcvrError.kind` against the
[error catalog](../../docs/error-catalog.md#unified-error-kinds). The
`assume_nearest_revision` and `acknowledge_startup_interrupt` keywords are
off by default; see the [open rules](../../docs/guides/api-guide.md#open-a-source).

`vdm` and `firmware` are read queries. `plan_tx_disable`, `plan_low_power`,
and `plan_reset` return caller-driven plans. `plan_select_application`,
`plan_firmware_update`, and `plan_diagnostics` are caller-driven steppers;
see [controls and advanced monitoring](../../docs/guides/api-guide.md#controls-and-advanced-monitoring).

## Overview

Python decoding facade for CMIS, SFF-8636, and SFF-8472. The public module is
`openxcvr`. It implements the cross-language facade in
[../README.md](../README.md#consumer-facade-contract): a canonical page map in,
a JSON-shaped dict out, plus SFF lane-signal flags and threshold decisions.

Modules under `openxcvr/_generated/` are private codegen outputs. Do not import
`openxcvr._generated` and do not edit those files by hand.

## Installation

The package is `openxcvr` (`pyproject.toml`, hatchling, Python >= 3.10, no
runtime dependencies). From the repository root:

```sh
pip install ./bindings/python
# local development:
pip install -e ./bindings/python
```

## Checked per-revision page decoders

Use the `*Checked` classes exported by `openxcvr` when you need individual
page fields rather than the aggregate result. The exports cover CMIS,
SFF-8636, and SFF-8472 pages with generated revision-aware decoders. Call
`decode_for_revision(revision_byte, page_bytes)` with the exact reported
revision as an `int` and the supplied buffer as `bytes`. The result has
`values` and a `present` record; check the presence bit before using a value
because a default value can mean the field does not exist at that revision.
An unknown revision, too-short buffer, or mismatch on a page with an
embedded revision is a `ValueError`. There is no nearest-revision fallback.

```python
from openxcvr import CmisLowerMemoryChecked

lower = bytes([0x18, 0x54]) + bytes(126)
checked = CmisLowerMemoryChecked.decode_for_revision(0x54, lower)
if checked.present.temp_mon_value:
    print(checked.values.temp_mon_value)
```

Other examples are `CmisPage14hDiagnosticsResultsChecked`,
`Sff8636LowerMemoryChecked`, and `Sff8472PageA0hBaseMemoryChecked`.
These standalone decoders do not load the native library.

## Page decoder example

The retained page-map facade is available without the native library.

Synthetic bytes only. CMIS lower memory byte 1 is the revision (`0x50` is
CMIS 5.0). Page `00h` bytes 1–16 are the vendor name; the facade strips
trailing spaces.

```python
from openxcvr import decode_cmis

lower = bytearray(128)
lower[1] = 0x50
page00h = bytearray(128)
page00h[1:17] = b"SYNTHETIC".ljust(16)

result = decode_cmis({"lower": bytes(lower), "00h": bytes(page00h)})
assert result["decode_status"] == "ok"
assert result["identity"]["vendor_name"] == "SYNTHETIC"
assert result["module"]["cmis_revision"] == "5.0"
```

## Usage

```python
from openxcvr import (
    decode_cmis,
    decode_sff8636,
    decode_sff8472,
    decode_sff8636_union_view,
    decode_sff8472_union_view,
    decode_sff8636_lane_signal_flags,
    decode_sff8472_lane_signal_flags,
    evaluate_sff8636_thresholds,
    evaluate_sff8472_thresholds,
)
```

Each decode takes `dict[str, bytes]` and returns a `dict`. Lane-flag functions
return `list[dict]`. Threshold functions return `dict`.

| Function | Required keys | Optional keys |
| --- | --- | --- |
| `decode_cmis` | `lower`, `00h` (>= 128 bytes) | `01h`, `11h`, VDM `20h`–`27h`, `28h`–`2dh`, `2fh` |
| `decode_sff8636` / `decode_sff8636_union_view` | `lower`, `00h` | `03h` is accepted and unread |
| `decode_sff8472` / `decode_sff8472_union_view` | lower `a0h` and diagnostics `a2h` (each at least 128 bytes; 128–255 bytes are zero-padded to 256) | none |
| `decode_sff8636_lane_signal_flags` | `lower` (short buffers are zero-padded to 128) | other SFF-8636 keys are allowed and unread |
| `decode_sff8472_lane_signal_flags` | `a0h`, `a2h` | none |
| `evaluate_sff8636_thresholds` | `lower`, `03h` (>= 128; never fabricated) | `00h` is allowed and unread |
| `evaluate_sff8472_thresholds` | `a0h`, `a2h` | none |

`decode_cmis` emits `lanes` and `flags` only when `11h` is present on a paged
module. Page `11h` without page `01h` raises `ValueError` (the Tx-bias
multiplier is on page `01h`). The `vdm` block is emitted only when the full
15-page set is supplied (`2eh` is not a key).

`decode_cmis`, `decode_sff8636`, and `decode_sff8472` require a known revision
byte (lower byte 1 for CMIS and SFF-8636; A0h byte 94 for SFF-8472). They
raise `ValueError`, not a result dict, for unspecified (`0x00`) and unknown
or unsupported revision bytes, including CMIS `0x55`. Since the post-0.3.0
strict revision change (`c9a9a6ce`), `decode_cmis` does not emit a
`decode_status: "rejected"` document. It validates the lower-page length
before checking the revision byte. To read a legacy SFF capture without
claiming any revision, call `decode_sff8636_union_view` or
`decode_sff8472_union_view` with the same pages. These functions ignore the
revision gate and decode the union of the facade's fields, not a guessed
revision. CMIS has no union view.

SFF-8636 lane records use 1-based `index` and include `rx_los`, `tx_disable`,
`tx_fault`, `tx_los`, `tx_cdr_lol`, `rx_cdr_lol`. `tx_adaptive_eq_fault` is
absent for compliance bytes `0x03`–`0x05` (revs 1.3–1.5). SFF-8472 has one
lane and no `tx_los` or CDR-LOL keys; `tx_adaptive_eq_fault` is absent unless
A0h byte 94 is `0x09` (rev 12.4), `0x0A` (rev 12.5), or a compliance byte this family does not
admit. When A0h byte 92 bit 6 is clear, `decode_sff8472` sets `flags`,
`monitoring`, and `lanes` to `None`. Aggregate SFF-8472 telemetry is
uncalibrated; `evaluate_sff8472_thresholds` applies internal or external
calibration.

```python
lower = bytearray(128)
lower[1] = 0x07  # compliance 2.5: adaptive-EQ is modeled
lower[3] = 0x11  # lane 1 Rx LOS and Tx LOS
lower[86] = 0x01  # lane 1 Tx disable
lower[22:24] = b"\x02\x00"  # 2.0 C

page03h = bytearray(128)
page03h[0:8] = bytes([0x01, 0x00, 0xFF, 0x00, 0x00, 0x80, 0xFF, 0x80])

lanes = decode_sff8636_lane_signal_flags({"lower": bytes(lower)})
assert lanes[0]["index"] == 1 and lanes[0]["rx_los"] is True

evaluation = evaluate_sff8636_thresholds({"lower": bytes(lower), "03h": bytes(page03h)})
assert evaluation["temperature"]["high_alarm"] is True
assert evaluation["temperature"]["high_warning"] is True
```

`evaluate_sff8636_thresholds` returns `temperature`, `supply_voltage`, and
per-lane lists `rx_power`, `tx_bias`, `tx_power`. Each value has `high_alarm`,
`low_alarm`, `high_warning`, `low_warning`. An all-zero threshold set does not
trip. `evaluate_sff8472_thresholds` returns the five A2h base monitors
(temperature, supply voltage, TX bias, TX power, RX power).

## Error handling

- Unknown canonical key: `ValueError` naming the family and key
  (`cmis pages: unknown key '2eh'`).
- Missing required key on decode or on the SFF-8472 helpers: `KeyError`.
- Unsupported revision: `ValueError` naming the family and byte.
- Required CMIS or SFF-8636 page shorter than 128 bytes: `ValueError` from
  the generated decoder (`expected >=128 bytes`).
- Either SFF-8472 aggregate page shorter than 128 bytes: `ValueError`
  (`sff-8472 <name>: expected >=128 bytes, got N`).
- `evaluate_sff8636_thresholds` with missing or short `03h`: `ValueError`
  `sff-8636 page03h: expected >=128 bytes, got N`.
- SFF-8472 A0h byte 92 with neither calibration bit set, on threshold
  evaluation only: `ValueError`
  `sff-8472 A0h:92: neither internal nor external calibration set`.

## Regeneration

Contributors regenerate generated pages from the repository root. Do not edit
`openxcvr/_generated/`.

```sh
tools/regen-python.sh              # cmis, sff-8636, sff-8472
tools/regen-python.sh cmis         # one family
tools/regen-all.sh                 # every language, including this one
```

`tools/regen-python.sh` runs
`cargo run -p openxcvr-codegen -- generate --spec <spec> --lang python --out bindings/python/openxcvr/_generated`.
The handwritten facade (`openxcvr/__init__.py`, `_cmis.py`, `_sff8636.py`,
`_sff8472.py`, `_common.py`) is not generated.

```sh
pytest bindings/python/tests
```

`tests/test_unified_identity.py` opens native handles and needs the Rust cdylib:
build `cargo build -p openxcvr-unified --release` first. The tests use the
release artifact under `target/` (or `CARGO_TARGET_DIR`) unless
`OPENXCVR_UNIFIED_LIBRARY` names it. Run the discovery tests on a host without
another copy configured system-wide, so they can exercise a missing library.
Import, legacy decoders, and canonical-JSON oracles do not need the cdylib.

## See also

- [Bindings overview](../README.md): the contract every binding follows
- [Consumer guide](../../docs/consumer-guide.md)
- [Documentation map](../../docs/README.md)
- [Glossary](../../docs/glossary.md)
