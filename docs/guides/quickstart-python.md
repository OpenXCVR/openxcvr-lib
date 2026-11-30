# Quickstart — Python

Read vendor identity, temperature, and supply voltage without knowing the
module's memory layout. Use Bash on Linux with Python 3.10 or newer, Rust
and Cargo, and a native toolchain. Start in the root of an `openxcvr-lib`
checkout.

## Install and read the sample

Use Python directly from the checkout. The command builds the Rust shared
library unless you supply an existing release build via the absolute path
in `OPENXCVR_UNIFIED_LIBRARY`. It opens the files that back the Rust
quickstart's [embedded sample](quickstart.md#install-and-read-the-sample).
No hardware, fixture download, or Python dependencies are needed.

```bash quickstart
(
set -eu
if [ -z "${OPENXCVR_UNIFIED_LIBRARY:-}" ]; then
    CARGO_TARGET_DIR="$PWD/target" cargo build -p openxcvr-unified --release
    export OPENXCVR_UNIFIED_LIBRARY="$PWD/target/release/libopenxcvr_unified.so"
fi
PYTHONPATH="$PWD/bindings/python" python3 - <<'EOF_PYTHON'
from openxcvr.unified import open_path

with open_path("tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin") as module:
    summary = module.summary()
    if summary.identity is not None and summary.identity.vendor_name is not None:
        print(f"vendor: {summary.identity.vendor_name}")
    if summary.readings is not None:
        if summary.readings.temperature_c is not None:
            print(f"temperature: {summary.readings.temperature_c:.2f} C")
        if summary.readings.supply_voltage_v is not None:
            print(f"supply: {summary.readings.supply_voltage_v:.2f} V")
EOF_PYTHON
)
```

Expect `vendor: CMIS_5_2_SYNTH`. The sample does not advertise temperature
or supply voltage. Missing readings are `None`, not zero. `summary()` also
includes health and status when available. Use `module.readings()` to
request only measurements from a source that supports them.

## Switch to a capture or live readings

Pass your own capture to `open_path`, or import `open_eeprom` instead and
pass it the `eeprom` path for the intended Linux port. Your process must be
able to read that file. The `with` block and queries are unchanged. Each
call performs a fresh read from a live source; the handle does not poll.
For direct bus access, see the [I2C open rules](api-guide.md#open-a-source).
For package installation, see the [Python binding](../../bindings/python/README.md).
