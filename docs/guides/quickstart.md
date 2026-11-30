# Quickstart — Rust

Read a transceiver's vendor name, temperature, and supply voltage without
looking up its memory layout. Use this guide for Rust, or follow the
[Python](quickstart-python.md), [Go](quickstart-go.md), [PHP](quickstart-php.md),
or [C](quickstart-c.md) quickstart.

## Install and read the sample

Install Rust 1.82 or newer with Cargo. Open Bash in the root of an
`openxcvr-lib` checkout. The project below installs no system packages: it
uses `openxcvr` as a local Cargo dependency and compiles in the
[synthetic sample](../../tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.md).
The sample needs no hardware, and the compiled program needs no capture at
runtime.

```bash quickstart
(
set -eu
work=$(mktemp -d "${QUICKSTART_SCRATCH:-${TMPDIR:-/tmp}}/openxcvr-XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/src"
cat > "$work/Cargo.toml" <<EOF_MANIFEST
[package]
name = "read-module"
version = "0.1.0"
edition = "2021"

[dependencies]
openxcvr = { path = "$PWD/crates/openxcvr" }
EOF_MANIFEST
cat > "$work/src/main.rs" <<'EOF_RUST'
use openxcvr::prelude::*;

macro_rules! sample {
    ($suffix:literal) => {
        include_bytes!(concat!(env!("SAMPLE_STEM"), $suffix)).as_slice()
    };
}

fn main() -> Result<(), XcvrError> {
    let pages = [
        ("lower", sample!(".lower.bin")),
        ("page-00h", sample!(".page-00h.bin")),
        ("page-01h", sample!(".page-01h.bin")),
        ("page-02h", sample!(".page-02h.bin")),
        ("page-10h", sample!(".page-10h.bin")),
        ("page-11h", sample!(".page-11h.bin")),
    ];
    let mut module = open_bytes(Bytes::Pages(&pages), OpenOptions::default())?;
    let summary = module.summary()?;
    if let Some(id) = summary.identity {
        if let Some(vendor) = id.vendor_name {
            println!("vendor: {vendor}");
        }
    }
    if let Some(readings) = summary.readings {
        if let Some(temp) = readings.temperature_c {
            println!("temperature: {temp:.2} C");
        }
        if let Some(volts) = readings.supply_voltage_v {
            println!("supply: {volts:.2} V");
        }
    }
    Ok(())
}
EOF_RUST
SAMPLE_STEM="$PWD/tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd" \
    CARGO_TARGET_DIR="$work/target" cargo run --quiet --manifest-path "$work/Cargo.toml"
)
```

Expect `vendor: CMIS_5_2_SYNTH`. The sample does not advertise temperature
or supply voltage, so it prints neither. `summary()` includes the areas
it can read, including health and status when available. For just
measurements, use `module.readings()` on a source that supports them.

## Switch to a capture or live readings

When adapting the program, replace `open_bytes` with `open_path`, passing
your capture path and `OpenOptions::default()`. To read a live Linux module,
use `open_eeprom` with the kernel driver's `eeprom` file path and the same
options. The file must belong to the intended port and be readable by your
process. Leave `summary()` or `readings()` unchanged and call it again to
get a fresh observation; the handle does not poll on its own.

If you own the I2C bus directly, see the [API guide](api-guide.md#open-a-source)
before using `open_i2c` and the startup acknowledgment option. For
family-specific work, the [API guide](api-guide.md) also covers the retained
Rust adapters.
