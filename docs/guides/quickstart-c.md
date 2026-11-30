# Quickstart — C

Read vendor identity, temperature, and supply voltage without knowing the
module's memory layout. Use Bash on Linux with a C99 compiler, Rust and
Cargo. Start in the root of an `openxcvr-lib` checkout.

## Install and read the sample

Compile against the checkout's unified header and Rust shared library.
Set `OPENXCVR_UNIFIED_LIBRARY` to an absolute release-library path to reuse an
existing build. The program opens the capture behind the Rust quickstart's
[embedded sample](quickstart.md#install-and-read-the-sample), so it does not
need a device.

```bash quickstart
(
set -eu
if [ -z "${OPENXCVR_UNIFIED_LIBRARY:-}" ]; then
    CARGO_TARGET_DIR="$PWD/target" cargo build -p openxcvr-unified --release
    OPENXCVR_UNIFIED_LIBRARY="$PWD/target/release/libopenxcvr_unified.so"
fi
work=$(mktemp -d "${QUICKSTART_SCRATCH:-${TMPDIR:-/tmp}}/openxcvr-XXXXXX")
trap 'rm -rf "$work"' EXIT
cat > "$work/main.c" <<'EOF_C'
#include <stdio.h>
#include "openxcvr/unified.h"

int main(void) {
    openxcvr_unified_xcvr *module = NULL;
    openxcvr_unified_summary *summary = NULL;
    openxcvr_unified_error *error = NULL;
    int code = openxcvr_unified_open_path(
        "tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin",
        NULL, &module, &error);
    if (code != 0) goto done;
    code = openxcvr_unified_read_summary(module, &summary, &error);
    if (code != 0) goto done;
    if (summary->identity && summary->identity->vendor_name.data) {
        openxcvr_unified_text vendor = summary->identity->vendor_name;
        printf("vendor: %.*s\n", (int)vendor.len, vendor.data);
    }
    if (summary->readings && summary->readings->has_temperature_c) {
        printf("temperature: %.2f C\n", summary->readings->temperature_c);
    }
    if (summary->readings && summary->readings->has_supply_voltage_v) {
        printf("supply: %.2f V\n", summary->readings->supply_voltage_v);
    }

done:
    if (code != 0) fprintf(stderr, "OpenXCVR error kind: %d\n", code);
    openxcvr_unified_error_free(error);
    openxcvr_unified_summary_free(summary);
    openxcvr_unified_close(module);
    return code != 0;
}
EOF_C
libdir=$(dirname "$OPENXCVR_UNIFIED_LIBRARY")
cc -std=c99 -Wall -Wextra -I bindings/c/include "$work/main.c" \
    "$OPENXCVR_UNIFIED_LIBRARY" -Wl,-rpath,"$libdir" -o "$work/read-module"
"$work/read-module"
)
```

Expect `vendor: CMIS_5_2_SYNTH`. The sample does not advertise temperature
or supply voltage. A missing area is a null pointer; check `has_` flags
before using optional numeric members. The summary also includes health
and status when available. Free only the summary, not its members. A null
options pointer uses the defaults.

## Switch to a capture or live readings

Replace the sample path with your capture path, or replace
`openxcvr_unified_open_path` with `openxcvr_unified_open_eeprom` and pass the
kernel driver's `eeprom` path for the intended Linux port. Your process
must be able to read it. Call `openxcvr_unified_read_summary` again for a
fresh observation. Direct bus access has separate
[I2C open rules](api-guide.md#open-a-source). For installation and linking
outside the checkout, see the [C binding](../../bindings/c/README.md).
