# Quickstart — Go

Read vendor identity, temperature, and supply voltage without knowing the
module's memory layout. Use Bash on Linux with Go 1.21 or newer, a C
compiler for cgo, and Rust and Cargo. Start in the root of an `openxcvr-lib`
checkout.

## Install and read the sample

This small Go project uses the binding from your checkout and loads its Rust
shared library. Set `OPENXCVR_UNIFIED_LIBRARY` to the absolute path of an
existing release build to reuse it. The capture is the data behind the Rust
quickstart's [embedded sample](quickstart.md#install-and-read-the-sample).
No hardware or fixture download is required.

```bash quickstart
(
set -eu
if [ -z "${OPENXCVR_UNIFIED_LIBRARY:-}" ]; then
    CARGO_TARGET_DIR="$PWD/target" cargo build -p openxcvr-unified --release
    export OPENXCVR_UNIFIED_LIBRARY="$PWD/target/release/libopenxcvr_unified.so"
fi
repo="$PWD"
work=$(mktemp -d "${QUICKSTART_SCRATCH:-${TMPDIR:-/tmp}}/openxcvr-XXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
go mod init read-module
go mod edit -require=github.com/OpenXCVR/openxcvr-lib/bindings/go@v0.0.0 \
    -replace="github.com/OpenXCVR/openxcvr-lib/bindings/go=$repo/bindings/go"
cat > main.go <<'EOF_GO'
package main

import (
    "fmt"
    "log"
    "os"

    "github.com/OpenXCVR/openxcvr-lib/bindings/go/unified"
)

func read(path string) error {
    module, err := unified.OpenPath(path)
    if err != nil {
        return err
    }
    defer module.Close()
    summary, err := module.Summary()
    if err != nil {
        return err
    }
    if id := summary.Identity; id != nil && id.VendorName != nil {
        fmt.Printf("vendor: %s\n", *id.VendorName)
    }
    if readings := summary.Readings; readings != nil {
        if readings.TemperatureC != nil {
            fmt.Printf("temperature: %.2f C\n", *readings.TemperatureC)
        }
        if readings.SupplyVoltageV != nil {
            fmt.Printf("supply: %.2f V\n", *readings.SupplyVoltageV)
        }
    }
    return nil
}

func main() {
    if err := read(os.Args[1]); err != nil {
        log.Fatal(err)
    }
}
EOF_GO
CGO_ENABLED=1 go run . "$repo/tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin"
)
```

Expect `vendor: CMIS_5_2_SYNTH`. The sample does not advertise temperature
or supply voltage. Missing readings are `nil`, not zero. `Summary()` includes
health and status when available. Use `module.Readings()` to request only
measurements from a source that supports them.

## Switch to a capture or live readings

Pass your own capture path, or replace `unified.OpenPath` with
`unified.OpenEEPROM` and pass the kernel driver's `eeprom` path for the intended
Linux port. Your process must be able to read it. Keep the same `Summary()`
call or query only `Readings()`; call again for a fresh live observation.
For direct I2C use see the [I2C open rules](api-guide.md#open-a-source).
For integrating the package, see the [Go binding](../../bindings/go/README.md).
