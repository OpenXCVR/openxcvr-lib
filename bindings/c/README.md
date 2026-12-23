# openxcvr C binding

## Unified API

Start with [`openxcvr/unified.h`](include/openxcvr/unified.h) for identity,
readings, health, and status from a capture or live module. The
[C quickstart](../../docs/guides/quickstart-c.md) builds and links a sample
program. For installation and linking, see the
[unified library build](#unified-library-optional) below.

Use `openxcvr_unified_open_path`, `openxcvr_unified_open_bytes`, or on Linux
`openxcvr_unified_open_eeprom`. Close the handle with
`openxcvr_unified_close`. The library owns allocated results; release them
with their matching free functions. The
[error catalog](../../docs/error-catalog.md#unified-error-kinds) lists the
stable error codes. Set the options' `size` when passing a non-null
options struct. `assume_nearest_revision` and `acknowledge_startup_interrupt`
are both off by default; see the [open rules](../../docs/guides/api-guide.md#open-a-source).

`openxcvr_unified_read_vdm` and `openxcvr_unified_read_firmware` are read
queries. `openxcvr_unified_plan_control` returns a caller-driven control
plan. `openxcvr_unified_begin_select_application`,
`openxcvr_unified_begin_firmware_update`, and
`openxcvr_unified_begin_diagnostics` start caller-driven steppers; see
[controls and advanced monitoring](../../docs/guides/api-guide.md#controls-and-advanced-monitoring).
`openxcvr_unified_apply_control`, `openxcvr_unified_apply_select_application`
and `openxcvr_unified_run_cdb` perform the transfers for you on an
`openxcvr_unified_live_transport` you opened for writing.

On an NVIDIA Spectrum switch, `openxcvr_unified_read_mst_switch` lists the
cages and `openxcvr_unified_open_mst` opens one. After a failure,
`openxcvr_unified_error_transport` tells an empty cage from a busy or
refused transfer.

## Overview

C99 library `libopenxcvr_c` for CMIS, SFF-8636, and SFF-8472. Public headers
live in `include/openxcvr/`. `generated/` is codegen. `src/openxcvr.c` is the
handwritten JSON aggregate layer.

The aggregate decoders are **not** the canonical page-map facade. There is no
lane-flag entry point, no threshold-evaluation entry point, and no canonical
key map. Python, Go, and TypeScript own that contract; see
[../README.md](../README.md#consumer-facade-contract). Callers pass loaded
`openxcvr_cmis_pages` / `openxcvr_sff8636_pages` / `openxcvr_sff8472_pages`
structs and receive JSON plus an `openxcvr_status`. The CMIS normalizer
admits major revisions 3, 4, and 5, emits `"rejected"` for other majors,
and uses `Unknown<n>` DPSM labels for non-catalog minors. The SFF normalizers
use the union view without exact revision admission. SFF-8636
`ext_spec_byte_192` is null for zero, names `0x02`, and labels other nonzero
codes `unknown`.

## C-specific supplied-input surfaces

These surfaces are separate from the JSON aggregate and the Rust-backed
unified C library. They describe behavior or work on caller-supplied bytes;
they do not run a state machine against a live module.

- [`generated/fsm/`](generated/fsm/) contains revision-aware CMIS module,
  data-path, and network-path state machine tables. Consumers compile the
  needed generated C sources; the tables are not linked into `libopenxcvr_c`.
- [`openxcvr/catalog.h`](include/openxcvr/catalog.h) resolves fields and
  exposes the generated family catalogs. [`openxcvr/observation.h`](include/openxcvr/observation.h)
  observes supplied values and plans the reads needed to fill a snapshot.
  Both are linked into `libopenxcvr_c`.
- [`generated/volatility/`](generated/volatility/) contains generated read
  volatility and side-effect tables for the three families. They are
  source-level data for consumers, not a live cache or acquisition service.

Do not edit `generated/`.

## Installation

CMake >= 3.16 and a C99 toolchain. From the repository root:

```sh
cmake -S bindings/c -B build/openxcvr-c -DCMAKE_BUILD_TYPE=Release
cmake --build build/openxcvr-c
cmake --install build/openxcvr-c --prefix /path/to/prefix
```

On Linux this builds `libopenxcvr_c.a` and `libopenxcvr_c.so` (macOS uses
`.dylib`). The installed `openxcvr.pc.in` becomes `lib/pkgconfig/openxcvr-c.pc`:

```sh
pkg-config --cflags --libs openxcvr-c
pkg-config --static --libs openxcvr-c    # adds Libs.private, including -lm when required
```

Against the build tree (no install), compile with
`-I bindings/c/include -I bindings/c/generated` and link `libopenxcvr_c`.
Dynamic consumers do not repeat `-lm`; static consumers need it because
`openxcvr_cmis_f16_to_double` uses `fma()`. `src/observation.c` refuses to
compile under `__FAST_MATH__` or a nonzero `FLT_EVAL_METHOD`.

Three C products come out of this directory:

- `openxcvr-c` (default). No Cargo. Static and shared `libopenxcvr_c`, the
  public headers, and `openxcvr-c.pc`.
- `openxcvr-unified` (`-DOPENXCVR_C_UNIFIED=ON`). Portable Rust-backed library
  for Linux, macOS, and Windows: static and shared `libopenxcvr_unified`,
  `openxcvr/unified.h`, and `openxcvr-unified.pc`. This option does not build
  the rich bridge and does not run `cmake/rich.cmake`'s Linux-only checks.
  Linux x86_64 is the verified host; the macOS and Windows rules are not run
  here.
- `openxcvr-c-rich` (`-DOPENXCVR_C_RICH=ON`). Native GNU/Linux only. It builds
  the rich application-records bridge and, from the same Cargo invocation, the
  unified library. Passing `-DOPENXCVR_C_UNIFIED=ON` as well still builds the
  crate once.

The rich application-records component is off unless `-DOPENXCVR_C_RICH=ON`.
Building either Rust-backed product from source needs Cargo and rustc.
Installed shared consumers do not need a Rust toolchain. See Usage.

```sh
ctest --test-dir build/openxcvr-c --output-on-failure
```

### Windows source build and package checks

The Windows CI SDK build uses LLVM's **GNU-style** `clang` / `clang++`
drivers (not `clang-cl` or `cl`), Ninja, and an initialized x64 Visual Studio
developer environment with the Windows SDK and dynamic MSVC CRT. From that
environment, with LLVM, Ninja, and Python available, PowerShell commands are:

```powershell
# Select one installation in PATH order, even when multiple LLVMs are present.
$clang = (Get-Command clang.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$clangxx = (Get-Command clang++.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
cmake -S bindings/c -B build/openxcvr-c -G Ninja -DCMAKE_BUILD_TYPE=Release `
  "-DCMAKE_C_COMPILER=$clang" "-DCMAKE_CXX_COMPILER=$clangxx" `
  -DCMAKE_C_COMPILER_TARGET=x86_64-pc-windows-msvc `
  -DCMAKE_CXX_COMPILER_TARGET=x86_64-pc-windows-msvc `
  -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL `
  -DCMAKE_WINDOWS_EXPORT_ALL_SYMBOLS=ON
cmake --build build/openxcvr-c
ctest --test-dir build/openxcvr-c --output-on-failure -E "openxcvr_c_installed_shared_link|openxcvr_c_installed_f16_consumer|openxcvr_c_checked_page_portability|openxcvr_c_installed_checked_consumer"
cmake --install build/openxcvr-c --prefix C:/path/to/prefix
```

The static target installs `lib/openxcvr_c_static.lib`; the DLL/import pair
is `bin/openxcvr_c.dll` + `lib/openxcvr_c.lib`. The dynamic MSVC CRT setting
is `/MD`-equivalent; CI separately compiles and runs actual `cl /W4 /MD`
static and shared consumers from an unpacked package and verifies it with
`dumpbin`. The four excluded CTests require Unix-oriented pkg-config/link
or kernel-style tooling and remain covered on POSIX. This is distinct from
claiming a `cl` source build or native Windows 11 runtime verification. The
workflow attaches the package to the run and does not publish it; see
[versioning](../../docs/versioning.md). Export-all-symbols
preserves the existing function-export DLL surface; public data such as
`openxcvr_cmis_vdm_page_tags` is available through the static archive.

### Parity test entry points

Tests use the CMake-selected Python interpreter (`Python3_EXECUTABLE` can
select it); `-DBUILD_TESTING=OFF` does not require Python for a library-only
build. `openxcvr_c_parity` with no arguments still runs all three golden
families and the lane-decode, latch, checksum, alarm, and read-error witnesses.
`openxcvr_c_parity --self-test` retains its scaffold check. The small Python
driver handles discovery, JSON comparison (the existing `compare_json.py`
semantics), subprocesses, and isolated temporary files; C retains the SDK
calls and status/size/padding checks. Each family must execute every discovered
non-underscore `*.json` golden and must be nonempty. Read-error directories
must yield `OPENXCVR_ERR_IO`: Linux exercises `fread`/`ferror` on a directory,
whereas Windows may reject it at `fopen`. Regular files test the 100-byte
refusal and independently exercise 127, 128, and 255 bytes for each SFF-8472
page.

## Page decoder example

Synthetic bytes only. The JSON writer reads the vendor name from page `00h`
bytes 1–16 and strips trailing spaces. Fill the raw arrays, then run the
generated page decoders into the struct the way `openxcvr_cmis_pages_load`
does, then the two-pass JSON call. A sizing pass with a null buffer returns
`OPENXCVR_ERR_SHORT_BUFFER` (or `OPENXCVR_OK` if the buffer already fits);
`*written` includes the terminating NUL.

```c
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "openxcvr/openxcvr.h"

int main(void) {
    openxcvr_cmis_pages pages;
    memset(&pages, 0, sizeof pages);
    pages.lower_raw[1] = 0x50; /* CMIS 5.0 */
    memset(pages.page00h_raw + 1, ' ', 16);
    memcpy(pages.page00h_raw + 1, "SYNTHETIC", 9);

    openxcvr_status st = openxcvr_decode_cmis_lower_memory(
        pages.lower_raw, sizeof pages.lower_raw, &pages.lower);
    if (st != OPENXCVR_OK) return 1;
    st = openxcvr_decode_cmis_page00h_administrative(
        pages.page00h_raw, sizeof pages.page00h_raw, &pages.page00h);
    if (st != OPENXCVR_OK) return 1;

    size_t needed = 0;
    st = openxcvr_decode_cmis_json(&pages, NULL, 0, &needed);
    if (st != OPENXCVR_OK && st != OPENXCVR_ERR_SHORT_BUFFER) return 1;
    char *json = malloc(needed);
    if (json == NULL) return 1;
    st = openxcvr_decode_cmis_json(&pages, json, needed, &needed);
    if (st != OPENXCVR_OK) {
        free(json);
        return 1;
    }
    if (strstr(json, "\"decode_status\":\"ok\"") == NULL ||
        strstr(json, "\"vendor_name\":\"SYNTHETIC\"") == NULL) {
        fprintf(stderr, "%s\n", json);
        free(json);
        return 1;
    }
    puts(json);
    free(json);
    return 0;
}
```

```sh
cc -std=c99 -Wall -Wextra -I bindings/c/include -I bindings/c/generated \
    quickstart.c build/openxcvr-c/libopenxcvr_c.a -lm -o quickstart
./quickstart
```

`-lopenxcvr_c` also works. If the shared library is selected, run it with
`LD_LIBRARY_PATH` pointing at the build directory, or install and use
pkg-config. The static archive above does not need that.

## Usage

### Aggregate JSON

```c
openxcvr_status openxcvr_cmis_pages_load(const char *fixture_dir, const char *stem, openxcvr_cmis_pages *out);
openxcvr_status openxcvr_decode_cmis_json(const openxcvr_cmis_pages *pages, char *buf, size_t len, size_t *written);
openxcvr_status openxcvr_sff8636_pages_load(const char *fixture_dir, const char *stem, openxcvr_sff8636_pages *out);
openxcvr_status openxcvr_decode_sff8636_json(const openxcvr_sff8636_pages *pages, char *buf, size_t len, size_t *written);
openxcvr_status openxcvr_sff8472_pages_load(const char *fixture_dir, const char *stem, openxcvr_sff8472_pages *out);
openxcvr_status openxcvr_decode_sff8472_json(const openxcvr_sff8472_pages *pages, char *buf, size_t len, size_t *written);
```

`openxcvr_cmis_pages` holds 128-byte `lower_raw`, `page00h_raw`, `page01h_raw`,
`page11h_raw`, `has_page01h`, `has_page11h`, the 15-slot VDM set (`vdm_raw`,
`has_vdm_page`; tags in `openxcvr_cmis_vdm_page_tags`, `2eh` excluded), and the
generated decoded structs. `openxcvr_cmis_pages_set_vdm` copies one 128-byte
page by tag. `openxcvr_cmis_pages_vdm_complete` is non-zero only for the full
set; a partial set emits no `vdm` object.

The `*_pages_load` helpers read fixture files (`<stem>.lower.bin`,
`<stem>.page-00h.bin`, and for CMIS the optional page files).
`openxcvr_sff8472_pages_load` reads `<stem>.a0h.bin` (lower memory) and
`<stem>.a2h.bin` (diagnostics). Each file below 128 bytes returns
`OPENXCVR_ERR_SHORT_BUFFER`; 128–255 bytes are zero-padded to 256 bytes.
File I/O errors still return `OPENXCVR_ERR_IO`. The fixed-size structs are
unchanged. In-memory callers copy bytes and call
`openxcvr_decode_cmis_lower_memory`, `openxcvr_decode_cmis_page00h_administrative`,
`openxcvr_decode_sff8636_lower_memory`,
`openxcvr_decode_sff8636_page00h_upper_administrative`,
`openxcvr_decode_page_a0h_base_memory`, and
`openxcvr_decode_page_a2h_diagnostics_base` themselves. The JSON writers read
identity and checksums from those structs and from the raw buffers; leaving
the structs zeroed drops every field that comes from the generated decode.

Unlike the post-0.3.0 strict Python, Go, and TypeScript facades, C rejects
an unknown CMIS major (the high nibble of lower raw byte 1 is not 3, 4,
or 5) with `decode_status: "rejected"`,
`rejection.reason: "unknown_major_revision: 0xNN"`, and
`rejection.detail: "Lower memory byte 1 = 0xNN; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1)."`
`NN` is the uppercase two-digit hex byte. The C function returns
`OPENXCVR_OK` if the document fits, not `OPENXCVR_ERR_UNSUPPORTED_REVISION`.
Successful SFF decodes are ok-only.
SFF-8472 emits `flags`, `monitoring`, and `lanes` as null when A0h byte 92
bit 6 is clear. SFF-8472 telemetry in this JSON is uncalibrated.

Page `11h` with `has_page11h` set and `has_page01h` clear returns
`OPENXCVR_ERR_INVALID_ARGUMENT` on a paged module (Tx-bias scaling is the
generated `page01h.tx_bias_current_scaling_factor`).

### Other public helpers

These are not the cross-language facade. Contracts are the headers.

- DPSM, declared in `include/openxcvr/openxcvr.h`:
  `openxcvr_cmis_dpsm_is_terminal_for_rev` and
  `openxcvr_cmis_dpsm_expected_active_terminal_for_rev`. Admitted revision
  bytes are `0x30`, `0x40`, `0x50`, `0x51`, `0x52`, `0x53`, and `0x54`. Any
  other byte is `OPENXCVR_ERR_UNSUPPORTED_REVISION`. A null output, or a
  `raw_state` above `0x0f` on the terminal predicate, is
  `OPENXCVR_ERR_INVALID_ARGUMENT`. Outputs are left unchanged on error.
  They are pure: no I/O.
- Revision-checked page decodes (generated):
  `openxcvr_decode_cmis_page01h_advertising_for_revision` and
  `openxcvr_decode_cmis_page11h_lane_status_for_revision`. Same seven revision
  bytes. Error order is null argument, then unsupported revision, then
  `len < 128`. Failures leave `*out` unchanged. Read `out.present` before
  `out.values`. Raw enum storage is not remapped; use
  `openxcvr_cmis_data_path_state_for_revision` (NULL when that raw is reserved
  at that revision).
- Rich application records (`include/openxcvr/application_records.h`), only
  when the rich library is built. `openxcvr_application_records` covers CMIS
  4.0 and 5.0–5.3 (not 5.4). Set `size` / `version` to `sizeof(request)` and
  `OPENXCVR_APPLICATION_RECORDS_VERSION`, then
  `openxcvr_application_records_free` the result. Do not free members.
  `openxcvr_application_records_footprint` and
  `openxcvr_application_records_from_ranges` are the sparse pair: the
  footprint names the bytes a record needs, and `from_ranges` decodes only
  the bytes the caller supplied.
  Default `openxcvr-c.pc` does not advertise these symbols.
  `pkg-config --cflags --libs openxcvr-c-rich` is the shared consumer;
  `--static` is the static consumer. Rich configure is native GNU/Linux only
  (GCC or Clang, 64-bit little-endian `x86_64` or `aarch64`). x86_64 is the
  verified host; aarch64 is not. macOS, Windows, cross compilation, and
  multi-config generators are rejected at configure time.
- `openxcvr_cmis_f16_to_double` (`include/openxcvr/observation.h`) converts a
  CMIS / SFF-8636 F16 code (`mantissa * 10^(scaled_exponent - 24)`, not IEEE
  binary16) to binary64, round-to-nearest ties-to-even.
- `openxcvr_field_read_prelude` and `openxcvr_field_read_remaining` plan in
  automatic storage (on the order of tens of KB, compiler-dependent). They
  are for ordinary user-space threads, not kernel or small fixed stacks.
  `openxcvr_observe_field` admits CMIS rows only when the snapshot revision
  byte matches and presence prerequisites hold. Page 14h selector-multiplexed
  rows need `openxcvr_observe_field_ctx`; the context-free call behaves as an
  empty context and returns not-supplied for those rows.

## Error handling

`include/openxcvr/status.h`:

| Code | Value | Typical cause on this surface |
| --- | --- | --- |
| `OPENXCVR_OK` | 0 | Success, including a CMIS `rejected` JSON document that fit |
| `OPENXCVR_ERR_INVALID_ARGUMENT` | 1 | NULL `pages` or NULL `written`; page 11h without page 01h; bad rich request |
| `OPENXCVR_ERR_SHORT_BUFFER` | 2 | JSON buffer shorter than `*written` (normal sizing pass); page `len < 128` |
| `OPENXCVR_ERR_IO` | 3 | `*_pages_load` could not read a fixture |
| `OPENXCVR_ERR_INSUFFICIENT_INPUT` | 4 | supplied-field reader past the span |
| `OPENXCVR_ERR_UNSUPPORTED_REVISION` | 5 | DPSM or checked-page revision byte outside the seven catalog bytes |
| `OPENXCVR_ERR_NO_MATCH` | 6 | catalog / footprint resolution |
| `OPENXCVR_ERR_AMBIGUOUS` | 7 | catalog resolution |
| `OPENXCVR_ERR_OUT_OF_RANGE` | 8 | catalog resolution |

`openxcvr_status_string` returns the name. Unknown CMIS major inside
`openxcvr_decode_cmis_json` is not status 5; it is JSON. There is no errno
and no allocated error object. `status.h` defines the `openxcvr_status` enum.
`unified.h` defines `openxcvr_unified_error_kind`. They are separate error
enumerations and are not interchangeable.

## Unified library (optional)

`-DOPENXCVR_C_UNIFIED=ON` installs the unified library without the rich bridge
and without `cmake/rich.cmake`'s Linux-only `application_records.h` checks:

```sh
cmake -S bindings/c -B build/openxcvr-unified -DCMAKE_BUILD_TYPE=Release \
  -DOPENXCVR_C_UNIFIED=ON -DOPENXCVR_C_RICH=OFF
```

On Linux the installed files are `lib/libopenxcvr_unified.a`,
`lib/libopenxcvr_unified.so` (SONAME `libopenxcvr_unified.so.0`),
`include/openxcvr/unified.h`, and `lib/pkgconfig/openxcvr-unified.pc`.
macOS installs that static archive, a SOVERSION 0 shared library (`.dylib`),
the header, and the pc file, and limits dynamic exports with an export list.
Windows installs `bin/openxcvr_unified.dll`, import library
`lib/openxcvr_unified.lib`, the Cargo static archive as
`lib/openxcvr_unified_static.lib` (it would otherwise collide with the import
library), the header, and the pc file, and limits exports with a module
definition. macOS and Windows were not run for this change.

Unified requires a single-config build (`CMAKE_BUILD_TYPE` empty, Debug,
Release, RelWithDebInfo, or MinSizeRel). Linux uses GCC or Clang with Ninja
or Makefiles. macOS uses AppleClang with Ninja or Makefiles and a matching
native arm64 or x86_64 Rust toolchain; universal builds and the artifact
workflow's arm64-to-x86_64 cross build are not supported for unified.

On Windows, use the [Windows source build](#windows-source-build-and-package-checks)
command above with `-DOPENXCVR_C_UNIFIED=ON`. Unified admits only GNU-style
Clang targeting `x86_64-pc-windows-msvc` with Ninja and a matching native
MSVC Rust toolchain. Use the x64 Visual Studio developer environment so Rust
can find `link.exe` and the SDK. Unified targets use the dynamic MSVC CRT;
`cl`, `clang-cl`, and MinGW source builds are not supported. For the unified
CTest checks, also put `llvm-readobj` and native pkgconf (as `pkg-config`)
on `PATH`; keep the four standalone C test exclusions shown above.
Cross compilation and multi-config generators are rejected by
`cmake/unified.cmake`, not by the rich Linux checks. The artifact workflow
currently enables the Rust-backed C libraries only on its Linux leg.

`-DOPENXCVR_C_RICH=ON` also installs this library, because the rich archive
links it. The Rust crate is `bindings/c/unified-ffi`, package
`openxcvr-unified`; its archive also backs the unchanged `openxcvr_c_rich`
header and C symbols. A configure with both options still runs Cargo once.
The default `openxcvr-c` build needs no Cargo.

Use `pkg-config --cflags --libs openxcvr-unified` for shared linking; on
Windows put the installed `bin` directory on `PATH` or place the DLL next to
the consumer executable. For static linking, add `--static` to obtain the
native dependencies and select the archive explicitly. With the documented
Windows Clang toolchain, replace `-lopenxcvr_unified` in those flags with the
path to `lib/openxcvr_unified_static.lib` and use the dynamic CRT (e.g.
`--target=x86_64-pc-windows-msvc -fuse-ld=lld-link -nostdlib -fms-runtime-lib=dll`
with the GNU-style Clang driver).

Open a capture path, copied flat bytes, or a
caller-owned read/write callback transport; read identity, inspect the standard,
list capabilities or check one concept. Concept codes, result layouts and call
prototypes are generated from the unified vocabulary. Typed outputs are owned
by the library and have matching `_free` functions. JSON entry points use the
same Rust values and canonical encoder, returning one owned string containing
the result or error. Fallible calls return 0 or the fixed error-kind code;
optional owned error details are separate from the status. `status.h`'s
`openxcvr_status` and `unified.h`'s `openxcvr_unified_error_kind` are separate
error enumerations; these kind codes are not `openxcvr_status` values.

Capability queries use advertisements and, for captures opened by path or
bytes, the capture's known extent. An advertised concept whose data is missing
from a capture is `not_supplied`; a negative advertisement is `not_advertised`.
Neither a callback transport nor the independent step API supplies a byte
extent, so an advertised concept on those sources is not a guarantee that a
later data read will succeed. Capability queries do not probe concept data.

Callbacks are synchronous on the calling thread. Retain callbacks and context
until close, contain foreign exceptions, and do not re-enter or close the same
handle from a callback. Handles are not thread-safe. See `unified.h` for prefix
sizes, initialization, ownership, error and panic contracts.

## Regeneration

From the repository root. Do not edit `generated/`. Use `tools/regen-c.sh`
(or `tools/regen-all.sh`) to invoke the codegen CLI:

```sh
tools/regen-c.sh           # cmis, sff-8636, sff-8472
tools/regen-c.sh cmis      # single spec (cmis | sff-8636 | sff-8472 | cmis-lt-1.0 | unified)
cargo run -p openxcvr-codegen -- generate --spec cmis --lang c --out bindings/c/generated
```

`src/openxcvr.c`, `src/observation.c`, `src/catalog.c`,
`src/application_records.c`, and the headers other than `unified.h` are handwritten.
`bindings/c/unified-ffi` is the shared Rust bridge for unified and rich calls.
`include/openxcvr/unified.h` and `unified-ffi/src/generated.rs` are generated by
`tools/regen-c.sh unified` (or `tools/regen-all.sh unified`); the Rust mirror is
rustfmt-formatted immediately after emission.

## See also

- [Bindings overview](../README.md): the contract every binding follows
- [Consumer guide](../../docs/consumer-guide.md)
- [Documentation map](../../docs/README.md)
- [Glossary](../../docs/glossary.md)
