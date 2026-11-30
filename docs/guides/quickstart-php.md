# Quickstart — PHP

Read vendor identity, temperature, and supply voltage without knowing the
module's memory layout. Use Bash on Linux with PHP 8.2 or newer, its FFI
extension, Rust and Cargo, and a native toolchain. Start in the root of an
`openxcvr-lib` checkout.

## Install and read the sample

This example loads the PHP classes straight from the checkout. It builds
and loads the Rust shared library unless `OPENXCVR_UNIFIED_LIBRARY` already
points to a release build. It opens the capture behind the Rust quickstart's
[embedded sample](quickstart.md#install-and-read-the-sample), so it needs no
hardware. `ffi.enable=1` applies only to this PHP command.

```bash quickstart
(
set -eu
if [ -z "${OPENXCVR_UNIFIED_LIBRARY:-}" ]; then
    CARGO_TARGET_DIR="$PWD/target" cargo build -p openxcvr-unified --release
    export OPENXCVR_UNIFIED_LIBRARY="$PWD/target/release/libopenxcvr_unified.so"
fi
php -d ffi.enable=1 <<'EOF_PHP'
<?php
use Openxcvr\Unified\Xcvr;

// Load the checkout's classes without installing Composer dependencies.
spl_autoload_register(static function (string $name): void {
    if (str_starts_with($name, 'Openxcvr\\')) {
        require 'bindings/php/src/' . str_replace('\\', '/', substr($name, 9)) . '.php';
    }
});

$module = Xcvr::openPath('tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin');
try {
    $summary = $module->summary();
    if (($vendor = $summary->identity?->vendor_name) !== null) {
        printf("vendor: %s\n", $vendor);
    }
    if (($temp = $summary->readings?->temperature_c) !== null) {
        printf("temperature: %.2f C\n", $temp);
    }
    if (($volts = $summary->readings?->supply_voltage_v) !== null) {
        printf("supply: %.2f V\n", $volts);
    }
} finally {
    $module->close();
}
EOF_PHP
)
```

Expect `vendor: CMIS_5_2_SYNTH`. The sample does not advertise temperature
or supply voltage. A missing reading is `null`, not zero. `summary()` includes
health and status when available. Use `$module->readings()` to request only
measurements from a source that supports them.

## Switch to a capture or live readings

Pass your capture path to `Xcvr::openPath`, or switch to `Xcvr::openEeprom`
and pass the kernel driver's `eeprom` path for the intended Linux port.
Your process must be able to read it. Keep the same queries and call them
again for fresh live readings. For direct I2C use, see the
[I2C open rules](api-guide.md#open-a-source). For regular Composer
installation, see the [PHP binding](../../bindings/php/README.md).
