# API guide

Use `Xcvr` to open a source and ask for values by name. These examples use
Rust; run the [quickstart for your language](quickstart.md) for a complete
program. See [concepts](concepts.md) for the shared rules and the
[error catalog](../error-catalog.md#unified-error-kinds) for failure kinds.

## Open a source

| Rust call | Use it for |
| --- | --- |
| `open_path` | A capture. The library detects the layout, including named page files, an A0h/A2h pair, a directory containing one capture, a dense image, or saved `ethtool -m` hex. |
| `open_bytes` | Bytes you already have: `Bytes::Flat` for a contiguous image, or `Bytes::Pages` for labeled slices. |
| `open_eeprom` | A live Linux kernel driver's `eeprom` file. The flat map exposes bank 0 only. |
| `open_sx_core` | A live cage on an NVIDIA Spectrum switch, by zero-based module number, through the `sx_core` driver. Bank 0 only. Rust only. |
| `open_mst` | A live cage on an NVIDIA Spectrum switch, by faceplate number or slot and module, through the switch ASIC's register mailbox on `/dev/mst/*_pciconf*`. Refuses a page or bank that is not there. The firmware of the one tested switch, an SN5600, reaches bank 0 only. Rust and C. |
| `open_i2c` | A live Linux i2c-dev adapter by bus number or device path. |
| `open_kmod` | A live OpenXCVR kernel module port number on Linux. |
| `open_transport` | A transport you supply. In Rust it implements `Transport`. |

Use `OpenOptions::default()` to refuse unknown revisions and startup
acknowledgment. Set `assume_nearest_revision` only if your application can
accept the [documented fallback](concepts.md#revision-handling). It does not
permit an unknown identifier.

For labeled captures, use `a0h` and `a2h` for SFF-8472. Use `lower` and
`page-00h`, `page-01h`, and so on for CMIS and SFF-8636. If the identifier
in a complete two-byte header contradicts the layout, the open returns
`invalid_request` even when revision fallback is enabled. A missing page
is different: supply only the bytes you have, without zero-padding them.

For `open_i2c` and `open_kmod`, use a Linux build with the `linux-i2c`
feature (on by default in Rust). `open_eeprom`, `open_sx_core` and `open_mst` on
Linux do not require that feature. To open SFF-8636 over direct I2C, the caller must decide whether
to allow the lower-byte-2 startup acknowledgment. Set
`OpenOptions::default().with_acknowledge_startup_interrupt(true)` only if you
intend that effect; the option is off by default. Without it, the open fails
with `state_changing_read` before reading that byte. CMIS 3.0 reads byte 2
without the option. If the SFF-8636 startup read says the data isn't ready,
there is no handle: handle `not_ready` before deciding whether to open again.
The option grants no permission to later reads. See the
[read-effect rules](concepts.md#reads-that-affect-a-module).

## Choose a query

| If you want… | Call… |
| --- | --- |
| Vendor, part number, or serial number | `identity()` |
| Connector, lane counts, or advertised applications | `media()` |
| Temperature, voltage, or per-lane measurements | `readings()` |
| Measurements compared with the module's thresholds | `health()` |
| Current module or lane status without clearing flags | `status()` |
| Latched flags, accepting that the live read may clear them | `latched_flags()` |
| A combined result from the five passive areas above | `summary()` |

`summary()` shares the observations within that one call and leaves out
unsupported areas. It doesn't read latched flags, and it does not hide I/O
or decode failures. Use a narrower query when you only need one area.
`capabilities()` lists support and refusals; `supports()` checks one
concept. `get()` errors if the requested concept is unsupported. A supported
area can still omit individual members: absence is not zero. A reported
zero of optical power is `no_power`, not a finite dBm value.

```rust
use openxcvr::prelude::*;

fn main() -> Result<(), XcvrError> {
    // Synthetic CMIS 5.3 image with both module monitors advertised.
    let mut lower = [0u8; 128];
    lower[0] = 0x18;
    lower[1] = 0x53;
    lower[14..16].copy_from_slice(&(25i16 * 256).to_be_bytes());
    lower[16..18].copy_from_slice(&33_000u16.to_be_bytes());
    let mut advertising = [0u8; 128];
    advertising[31] = 0b11;
    let pages = [("lower", lower.as_slice()), ("page-01h", advertising.as_slice())];
    let mut module = open_bytes(Bytes::Pages(&pages), OpenOptions::default())?;
    let readings = module.readings()?;
    assert_eq!(readings.temperature_c, Some(25.0));
    assert!((readings.supply_voltage_v.unwrap() - 3.3).abs() < 1e-9);
    assert!(!readings.standard.assumed);
    Ok(())
}
```

## Controls and advanced monitoring

`vdm()` and `firmware()` are read queries. The latter reads passive firmware
registers; it does not issue a CDB command. See the
[unified handle source](../../crates/openxcvr/src/xcvr/handle.rs) and
[binding guides](../../bindings/README.md#unified-api).

Controls (`plan_tx_disable`, `plan_low_power`, `plan_reset`) return
[caller-driven plans](../../crates/openxcvr/src/xcvr/controls.rs). The
[application](../../crates/openxcvr/src/xcvr/application_select.rs),
[firmware](../../crates/openxcvr/src/xcvr/firmware_update.rs), and
[diagnostics](../../crates/openxcvr/src/xcvr/diagnostics.rs) steppers are
`plan_select_application`, `plan_firmware_update`, and `plan_diagnostics`.
They are caller-driven: the caller performs the actions, supplies results
and elapsed time, and decides what to do after a failure. A handle does not
execute control writes or run a procedure on its own.

To have the library perform the transfers, pass a plan and a transport you
opened for writing to `xcvr::apply_control` or `xcvr::apply_application_select`.
`xcvr::run_cdb` sends one CDB command the same way. Each call
[blocks until its plan ends](../../crates/openxcvr/src/xcvr/execute.rs), keeps
no state and never repeats a write. `apply_control` reads the control back:
`NotHeld` means the module, or a switch that manages it, did not keep the
written value. A failure does not undo earlier writes.

The Rust blocks below cover the retained adapters and utilities.
`cargo test --doc -p openxcvr` compiles them; the examples that open a
fixture path are compiled only.

## Prelude

`xcvr::Xcvr` is the primary unified API. `use openxcvr::prelude::*;`
imports that handle as `Xcvr`, the open functions (`open_path`,
`open_bytes`, `open_transport`, `open_i2c`, `open_eeprom`, `open_kmod`),
and the unified vocabulary (`Identity`, `Media`, `Readings`, `Health`,
`Status`, `Summary`).

`UnifiedModule` is the retained `Module`-trait / advanced layer:
positional mmap constructors and custom transports. The same import also
pulls in `detect`, `dispatch_identifier`, `Detected`, `SpecKind`,
`Module`, `ModuleError`, `Rev`, `Family`, the revision-report types,
`evaluate` / `Thresholds`, and the identity and lane value types. It
re-exports; it adds no behaviour. `evaluate` here is the alarm/warning
decision, not access, thermal, or state-machine evaluation.

```rust
use openxcvr::prelude::*;

fn main() -> Result<(), XcvrError> {
    let mut lower = [0u8; 128];
    lower[0] = 0x18;
    lower[1] = 0x53;
    let module = open_bytes(Bytes::Flat(&lower), OpenOptions::default())?;
    assert_eq!(module.standard().decoded_revision, Rev::CMIS_5_3);
    Ok(())
}
```

```rust
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(dispatch_identifier(0x03, 0x00)?, SpecKind::Sff8472);
    assert_eq!(dispatch_identifier(0x11, 0x00)?, SpecKind::Sff8636);
    assert_eq!(dispatch_identifier(0x18, 0x50)?, SpecKind::Cmis);
    assert_eq!(dispatch_identifier(0x18, 0x00)?, SpecKind::Cmis);
    let decision = evaluate(
        25.0,
        &Thresholds {
            high_alarm: Some(80.0),
            low_alarm: Some(-10.0),
            high_warning: Some(70.0),
            low_warning: Some(0.0),
        },
    )
    .expect("finite measurement and thresholds");
    assert!(decision.is_within_bounds());
    let at_bound = evaluate(
        80.0,
        &Thresholds {
            high_alarm: Some(80.0),
            ..Thresholds::default()
        },
    )
    .expect("finite measurement and thresholds");
    assert!(at_bound.high_alarm);
    Ok(())
}
```

`dispatch_identifier(byte0, byte1)` routes the SFF-8024 identifier.
Byte 1 does not affect routing for any identifier; the parameter stays
because the signature is public. QSFP-DD (`0x18`) and OSFP (`0x19`) are
CMIS whatever byte 1 says (SFF-8024 Rev 4.14 Table 3-1 names CMIS as
their only management interface), and byte 1 is then the CMIS revision.
`0x02`/`0x03` are SFF-8472. `0x0C`/`0x0D`/`0x11`/`0x17` are SFF-8636.
`0x1B` and `0x1E`–`0x25` are CMIS. Anything else is
`ModuleError::UnknownIdentifier`. Routing is not revision admission.

## Detect

`detect` reads the identifier and the family's revision byte through any
[`Transport`](../../crates/openxcvr-core/src/transport.rs).
[`BufTransport`](../../crates/openxcvr-core/src/transport.rs) is the
in-tree buffer transport for one address (`0x50`, also accepted as `0xA0`)
with lower memory at offset 0 and 128 bytes per upper page in bank 0.
A hardware backend implements the same `read` / `write` / `probe` methods;
this example does not open a device.

```rust
use openxcvr::core::transport::BufTransport;
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut image = vec![0u8; 128];
    image[0] = 0x18; // QSFP-DD
    image[1] = 0x52; // CMIS 5.2
    let mut transport = BufTransport::from_slice(&image);
    let detected = detect(&mut transport)?;
    assert_eq!(detected.kind, SpecKind::Cmis);
    assert_eq!(detected.rev, Rev::CMIS_5_2);

    image[0] = 0x1B; // DSFP, always CMIS
    image[1] = 0x00; // not a known CMIS revision
    let mut transport = BufTransport::from_slice(&image);
    let err = match detect(&mut transport) {
        Ok(_) => return Err(std::io::Error::other("0x00 must not decode as a revision").into()),
        Err(err) => err,
    };
    assert!(err.is_unsupported_revision());
    Ok(())
}
```

`ModuleError::Detection` displays as `module detection error`. The
`DetectError` (byte and known revisions) is `Error::source`, not the
`Display` text. See [error handling](error-handling.md).

## Memory-map constructors

These `UnifiedModule` constructors are the advanced `Module`-trait layer,
not `xcvr::Xcvr`. Prefer `open_path` or `open_bytes` when the primary
unified handle is enough.

Paths below are the synthetic fixtures committed in this repo (vendor
string `OPENXCVR`), not hardware captures. Run from the repository root
so the relative paths resolve.

`open_sff8472_mmap(a0h, a2h)` and `open_sff8636_mmap(lower, 00h, 01h, 02h, 03h)`
do not detect a revision. `open_auto_mmap` probes byte 0 of `lower`, then
opens only that family's files. For an SFP image, pass the A0h file as
`lower` as well; the unused page arguments are not opened.
`open_cmis_mmap(lower, 00h, 01h, 02h, 03h, 04h, 05h)` detects the CMIS
revision and requires every one of those files.

```rust,no_run
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a0h = "tests/fixtures/sff-8472/synthetic-sfp28-25g-sr.a0h.bin";
    let a2h = "tests/fixtures/sff-8472/synthetic-sfp28-25g-sr.a2h.bin";
    let agnostic = UnifiedModule::open_sff8472_mmap(a0h, a2h)?;
    assert!(agnostic.detected_rev().is_none());
    assert!(matches!(
        agnostic.revision_report(),
        Err(RevisionReportError::RevisionNotDetected)
    ));
    assert_eq!(agnostic.vendor_info()?.name, "OPENXCVR");

    let module = UnifiedModule::open_auto_mmap(a0h, a0h, a0h, a0h, a0h, a0h, a0h, a0h, a2h)?;
    assert_eq!(module.detected_rev(), Some(Rev::SFF8472_10_4));
    assert_eq!(module.vendor_info()?.name, "OPENXCVR");
    assert_eq!(module.flags()?.lanes.len(), 1);
    Ok(())
}
```

A0h byte 94 in that synthetic image is `0x04`, which
`Rev::from_compliance_byte_sff8472` maps to `Rev::SFF8472_10_4`. The
fixture's prose header is not what detection returns.

```rust,no_run
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stem = "tests/fixtures/sff-8636/synthetic-qsfp28-aoc-100g-sr4";
    let module = UnifiedModule::open_sff8636_mmap(
        format!("{stem}.lower.bin"),
        format!("{stem}.page-00h.bin"),
        format!("{stem}.page-01h.bin"),
        format!("{stem}.page-02h.bin"),
        format!("{stem}.page-03h.bin"),
    )?;
    assert!(module.detected_rev().is_none());
    assert_eq!(module.vendor_info()?.name, "OPENXCVR");
    assert_eq!(module.lanes()?.len(), 4);

    // Lower byte 1 is 0x00 (unspecified). Auto-open must not assume a revision.
    let opened = UnifiedModule::open_auto_mmap(
        format!("{stem}.lower.bin"),
        format!("{stem}.page-00h.bin"),
        format!("{stem}.page-01h.bin"),
        format!("{stem}.page-02h.bin"),
        format!("{stem}.page-03h.bin"),
        format!("{stem}.lower.bin"),
        format!("{stem}.lower.bin"),
        format!("{stem}.lower.bin"),
        format!("{stem}.lower.bin"),
    );
    let Err(err) = opened else {
        return Err(std::io::Error::other("unspecified compliance must fail closed").into());
    };
    assert!(err.is_unsupported_revision());
    Ok(())
}
```

The committed synthetic CMIS 5.2 image has lower memory and pages 00h, 01h,
02h, 10h, and 11h. It does not have 03h–05h, so `open_cmis_mmap` cannot
open it. The [quickstart](quickstart.md) uses `CmisModule::from_bytes` on
an embedded image instead. Pointing `open_cmis_mmap` at the missing page
is an I/O error, not a guessed module:

```rust,no_run
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stem = "tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd";
    let opened = UnifiedModule::open_cmis_mmap(
        format!("{stem}.lower.bin"),
        format!("{stem}.page-00h.bin"),
        format!("{stem}.page-01h.bin"),
        format!("{stem}.page-02h.bin"),
        format!("{stem}.page-03h.bin"),
        format!("{stem}.page-04h.bin"),
        format!("{stem}.page-05h.bin"),
    );
    match opened {
        Err(ModuleError::Io(_)) => Ok(()),
        Err(other) => Err(other.into()),
        Ok(_) => Err(std::io::Error::other("03h-05h are not in this fixture").into()),
    }
}
```

## Custom transport

Build the family adapter over your `Transport`, then box it.
`Sff8472Module::open` detects A0h byte 94. This `BufTransport` example
can read the identifier and revision, but not a full 256-byte A0h window
or any A2h diagnostics. For those reads from an offline capture, use
`UnifiedModule::open_sff8472_mmap` with separate A0h and A2h files.
`open_custom` dispatches `Module` reads and retains the revision the
adapter already proved:

```rust
use openxcvr::core::transport::BufTransport;
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut image = vec![0u8; 128];
    image[94] = 0x04;
    let adapter = openxcvr::Sff8472Module::open(BufTransport::from_slice(&image))?;
    assert_eq!(adapter.detected_rev(), Some(Rev::SFF8472_10_4));
    let unified = UnifiedModule::open_custom(adapter);
    assert_eq!(unified.detected_rev(), Some(Rev::SFF8472_10_4));
    assert_eq!(unified.revision_report()?.rev, Rev::SFF8472_10_4);
    Ok(())
}
```

Per-spec methods beyond `Module` stay on the concrete adapter. Call them
before `open_custom`, or keep the adapter and do not rely on the unified
handle to recover them.

## Revision and field availability

`revision_report` needs `detected_rev()`. Otherwise call
`field_availability` with the catalog and the `Rev` you already hold.
Windows are schema `since` (inclusive) / `until` (exclusive). A gated name
stays in the report. `None` from `field` means the schema has no such name.

```rust
use openxcvr::catalog::family_catalog;
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = match family_catalog(Family::Cmis) {
        Some(catalog) => catalog,
        None => return Err(std::io::Error::other("CMIS catalog missing").into()),
    };
    let at_4_0 = field_availability(catalog, Rev::CMIS_4_0)?;
    assert!(at_4_0.field("mci_max_speed").unwrap().is_gated());
    assert!(at_4_0.field("twi_max_speed_cmis4").unwrap().is_available());
    assert!(at_4_0.field("not_a_schema_field").is_none());

    let at_5_2 = field_availability(catalog, Rev::CMIS_5_2)?;
    assert!(at_5_2.field("temp_mon_value").unwrap().is_available());
    assert!(at_5_2.field("vendor_name").unwrap().is_available());

    match field_availability(catalog, Rev::SFF8472_10_4) {
        Err(RevisionReportError::UnsupportedRevision { .. }) => {}
        Ok(_) => return Err(std::io::Error::other("cross-family rev must be refused").into()),
        Err(other) => return Err(other.into()),
    }
    assert!(family_catalog(Family::CCmis).is_none());
    assert!(family_catalog(Family::Elsfp).is_none());
    Ok(())
}
```

On the detect-once SFF-8472 handle from the mmap section,
`revision_report()?.field("vendor_name")` is available. The report's
`Display` is the revision label plus available and gated counts. It does
not re-read the module.

## Thresholds

`evaluate(measurement, &Thresholds)` is inclusive: a value equal to a
bound trips it. `None` disables that bound. This is not the latched flag
bits in the memory map; those come from `flags()`. Clearing or acting on
an alarm is the caller's decision.

The prelude snippet above is the call. `ThresholdEvaluation::is_within_bounds`
is false when any of `high_alarm`, `low_alarm`, `high_warning`, or
`low_warning` is set.

## Lane flags

`lanes()` returns [`LaneStatus`](../../crates/openxcvr-core/src/types.rs):
optical power, bias, and signal flags (`rx_los`, `tx_fault`, …). Absent
monitors are `None`, not zero. Index is one-based: `1` is the first lane.

`flags()` returns [`ModuleFlags`](../../crates/openxcvr-core/src/types.rs).
`temp_high_alarm` and the other module booleans are the latched
alarm/warning bits. `flags.lanes` is `Vec<LaneFlags>` (Rx/Tx power and
bias alarm/warning), positionally aligned with `lanes()`: entry `i` is the
lane whose `LaneStatus::index` is `i + 1`. A `false` flag
means the bound was not met, not that the monitor exists.

The SFF-8472 mmap snippet reads `flags()?.lanes` (one lane on that
image). The QSFP28 mmap snippet reads `lanes()?.len()` (four). Setting
bits without a module is the test kit below.

## Test kit

[`openxcvr::core::testkit`](../../crates/openxcvr-core/src/testkit.rs) is
an in-memory `Module`, a fixed-length `PageBuilder`, and assertion
helpers. Unset accessors return `ModuleError::Unsupported`. A stored
`None` temperature is a present monitor with no sample, not the same
error. No I/O and no clock.

```rust
use openxcvr::core::testkit::{assert_close, assert_lanes, LaneExpectation, MockModule, PageBuilder};
use openxcvr::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module = MockModule::new()
        .with_identifier(0x11)
        .with_lane_count(1)
        .with_lanes(vec![LaneStatus {
            index: 1,
            rx_los: Some(true),
            rx_power_mw: Some(0.5),
            ..LaneStatus::default()
        }])
        .with_flags(ModuleFlags {
            lanes: vec![LaneFlags {
                rx_power_high_alarm: true,
                ..LaneFlags::default()
            }],
            ..ModuleFlags::default()
        });
    let unified = UnifiedModule::open_custom(module);
    assert_eq!(unified.identifier()?, 0x11);
    assert!(unified.flags()?.lanes[0].rx_power_high_alarm);
    assert_lanes(
        &unified.lanes()?,
        &[LaneExpectation {
            index: 1,
            rx_los: Some(true),
            rx_power_mw: Some(0.5),
            ..LaneExpectation::default()
        }],
        0.0,
    )?;
    assert_close("rx_power_mw", 0.5, 0.5, 0.0)?;
    let mut page = PageBuilder::new(4);
    page.set_u8(1, 0x0a)?;
    assert_eq!(page.as_bytes()[1], 0x0a);
    assert!(matches!(
        MockModule::new().identifier(),
        Err(ModuleError::Unsupported)
    ));
    Ok(())
}
```

`assert_lanes` compares the set of one-based indexes. A `None` field on
`LaneExpectation` is not compared. Power uses an absolute tolerance; NaN
never matches. `PageBuilder` does not grow: a write past `len` is
`TestKitError::PageWrite`.

Binding JSON lane records use the same one-based `index` as
`LaneStatus::index`.

## Where next

[Error handling](error-handling.md) and the [error catalog](../error-catalog.md).
Runnable programs, from the repository root: `cargo run -p openxcvr --example zero-setup`,
`explore-module`, `quickstart`, `read-vendor-info`, `dispatch-across-specs`,
`error-handling`.
