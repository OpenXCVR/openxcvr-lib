# openxcvr PHP bindings

## Unified API

Start with [`Openxcvr\Unified\Xcvr`](src/Unified/Xcvr.php) for captures and
live modules. The [PHP quickstart](../../docs/guides/quickstart-php.md) shows
how to build and load the shared library with `OPENXCVR_UNIFIED_LIBRARY`.
Unified opens need PHP FFI; the page decoders below do not. Autoloading a
unified class does not load the native library.

Native library search order:

1. If `OPENXCVR_UNIFIED_LIBRARY` is set, try only that file. Use an absolute
   path, or a path relative to the process's current directory. An empty,
   missing, or unusable override throws `LibraryNotFoundError`; there is no
   fallback.
2. Try `<installed Composer package root>/native/<filename>`, next to the
   package's `src/` directory. The library is not bundled by default.
3. Use the platform library search. On Linux, pass `libopenxcvr_unified.so`
   by name to FFI (e.g. for `LD_LIBRARY_PATH`). On macOS, try
   `@rpath/libopenxcvr_unified.dylib` and then that filename in `/usr/local/lib`
   and `/usr/lib`; `dyld` also honors applicable launch-time settings such as
   `DYLD_LIBRARY_PATH`. On Windows, look for `openxcvr_unified.dll` in the
   PHP executable's directory and then in absolute `PATH` entries, in order.

The binding does not search the current working directory or build the
library. Use absolute directories in any OS loader configuration. On macOS,
a file candidate is rejected if `dyld` maps a different file. Remove any
conflicting `DYLD_LIBRARY_PATH` settings when using an explicit override.
The first unified open loads and resolves the FFI declarations. The load
result (success or failure) is cached for the PHP request; changing the
configuration after that requires a fresh request (a new CLI process).

Use `Xcvr::openPath`, `Xcvr::openBytes`, or on Linux `Xcvr::openEeprom`.
Close the handle with `close()`. Results are typed read-only objects. On an
`XcvrError`, match its `kind` against the
[error catalog](../../docs/error-catalog.md#unified-error-kinds).
The `assumeNearestRevision` and `acknowledgeStartupInterrupt` arguments are
off by default; see the [open rules](../../docs/guides/api-guide.md#open-a-source).

`vdm` and `firmware` are read queries. `planTxDisable`, `planLowPower`, and
`planReset` return caller-driven plans. `planSelectApplication`,
`planFirmwareUpdate`, and `planDiagnostics` are caller-driven steppers; see
[controls and advanced monitoring](../../docs/guides/api-guide.md#controls-and-advanced-monitoring).

## Overview

PHP 8.2 facade for CMIS, SFF-8636, and SFF-8472. The class is
`Openxcvr\OpenxcvrDecoder` (`src/OpenxcvrDecoder.php`), which pulls in
`OpenxcvrCmisDecoder`, `OpenxcvrSff8636Decoder`, and `OpenxcvrSff8472Decoder`.
It does **not** implement the canonical page map, lane-flag functions, or
threshold evaluators. Those remain Python, Go, and TypeScript only; see
[../README.md](../README.md#consumer-facade-contract).

`src/Generated/` is codegen (namespace `Openxcvr\Generated`). Do not edit it
and do not call generated page classes as the cross-language API.

## Installation

Composer package name `petabitscale/openxcvr` (`composer.json`). This
repository does not publish it; consume the checkout. Require PHP `^8.2`.
There are no runtime Composer dependencies; `phpunit/phpunit` ^11 is
`require-dev` only.

From a consumer project, use a path repository:

```json
{
  "repositories": [
    { "type": "path", "url": "../openxcvr-lib/bindings/php", "options": { "symlink": false } }
  ],
  "require": { "petabitscale/openxcvr": "*" }
}
```

For development inside this directory: `composer install`.

PSR-4 maps `Openxcvr\` to `src/`.

## Page decoder example

The retained `OpenxcvrDecoder` facade is available without the native library.

Synthetic bytes only. Lower byte 1 `0x50` is CMIS 5.0. Page `00h` bytes 1–16
are the vendor name; trailing spaces are stripped. Empty strings for the
optional pages mean those pages are absent.

```php
<?php
declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use Openxcvr\OpenxcvrDecoder;

$lower = str_repeat("\0", 128);
$lower[1] = "\x50";
$page00h = str_repeat("\0", 128);
$page00h = substr_replace($page00h, str_pad('SYNTHETIC', 16), 1, 16);

$result = OpenxcvrDecoder::decodeCmis($lower, $page00h);
assert($result['decode_status'] === 'ok');
assert($result['identity']['vendor_name'] === 'SYNTHETIC');
assert($result['module']['cmis_revision'] === '5.0');
```

Run that file with `php` from `bindings/php` after `composer install` (or
`composer dump-autoload`).

## Usage

All three entry points are static and return an `array` shaped like the shared
JSON document.

```php
OpenxcvrDecoder::decodeCmis(
    string $lower,
    string $page00h,
    string $page01h = '',
    string $page11h = '',
    array $vdmPages = []
): array;

OpenxcvrDecoder::decodeSff8636(string $lower, string $page00h): array;
OpenxcvrDecoder::decodeSff8472(string $a0h, string $a2h): array;
```

`decodeCmis` requires `lower` of at least 128 bytes. Omitted or empty (`''`)
`page01h` and `page11h` are absent; an explicitly supplied 1–127-byte page
is refused even on a flat-memory module. `lanes` and `flags` are decoded
only when `page11h` is present and the module is not flat memory.
`$vdmPages` is keyed `'20h'`..`'2fh'` excluding `'2eh'`; the `vdm` element is
present only when every page of that set is supplied.

Unlike the post-0.3.0 strict Python, Go, and TypeScript facades, PHP returns
`decode_status: "rejected"`, `rejection.reason: "unknown_major_revision: 0xNN"`,
and `rejection.detail: "Lower memory byte 1 = 0xNN; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1)."`
for an unknown CMIS major (not 3, 4, or 5), without throwing. `NN` is the
uppercase two-digit hex byte.

`decodeSff8636` reads lower memory and upper page `00h` (each at least 128
bytes via the generated decoders) and always returns `decode_status` `'ok'`.
`decodeSff8472` requires both lower `a0h` and diagnostics `a2h` to have at
least 128 bytes and zero-pads pages of 128–255 bytes to 256. When A0h byte 92
bit 6 is clear, `flags`, `monitoring`, and `lanes` are `null`. Aggregate SFF-8472
telemetry is uncalibrated: external calibration constants are not applied.
There is no PHP threshold-evaluation function.

There is no separate lane-flag API. Lane objects inside `decodeSff8636` and
`decodeSff8472` use 1-based `index`.

## Error handling

- `lower` shorter than 128 in `decodeCmis`: `InvalidArgumentException`
  `lower page too short: N bytes`, before the revision check.
- An admitted `page00h` / SFF page shorter than the generated decoder width:
  `InvalidArgumentException` from `Openxcvr\Generated\...::decode`
  (`requires 128 bytes, got N`).
- An explicitly supplied `page01h` or `page11h` of 1–127 bytes:
  `InvalidArgumentException` (`page 01h too short: N bytes` or
  `page 11h too short: N bytes`), before the revision check.
- On an admitted paged module, page `11h` present with `page01h` absent:
  `RuntimeException` `page 11h present but page 01h missing (Tx-bias multiplier)`.
- Either SFF-8472 page shorter than 128 bytes: `InvalidArgumentException`
  (`a0h too short: N bytes` or `a2h too short: N bytes`).

Unknown page-map keys are not a PHP concern: the facade takes positional
strings, not a map.

## Regeneration

From the repository root. Do not edit `src/Generated/`.

```sh
tools/regen-all.sh cmis
cargo run -p openxcvr-codegen -- generate --spec cmis --lang php \
    --out bindings/php/src/Generated
```

There is no `tools/regen-php.sh`. `OpenxcvrDecoder.php` and the three decoder
traits are handwritten.

CI runs `cd bindings/php && ./vendor/bin/phpunit` (see
`.github/workflows/parity.yml`). To test native discovery without Composer,
build `cargo build -p openxcvr-unified --release` and run
`php -d ffi.enable=1 bindings/php/tests/native_discovery.php` from the
repository root. Run it without another copy configured system-wide so it
can exercise a missing library.

## See also

- [Bindings overview](../README.md): the contract every binding follows
- [Consumer guide](../../docs/consumer-guide.md)
- [Documentation map](../../docs/README.md)
- [Glossary](../../docs/glossary.md)
