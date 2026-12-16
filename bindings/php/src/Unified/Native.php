<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** Lazy, sticky native loader and ownership helpers. No FFI callbacks exist. */
final class Native
{
    public const EXPECTED_ABI_VERSION = 1;
    private const ABI_DECLARATION = 'uint32_t openxcvr_unified_abi_version(void);';
    private static ?\FFI $library = null;
    private static ?LibraryNotFoundError $failure = null;
    public static function library(): \FFI
    {
        if (self::$failure !== null) { throw self::$failure; }
        if (self::$library !== null) { return self::$library; }
        $override = getenv('OPENXCVR_UNIFIED_LIBRARY');
        $name = match (PHP_OS_FAMILY) {
            'Darwin' => 'libopenxcvr_unified.dylib',
            'Windows' => 'openxcvr_unified.dll',
            default => 'libopenxcvr_unified.so',
        };
        $failures = [];
        $lastError = null;
        if (!extension_loaded('ffi')) {
            $lastError = new \RuntimeException('FFI extension is missing');
            $failures[] = $lastError->getMessage();
        } else {
            $candidates = $override === false ? self::candidates($name) : [[$override, true]];
            foreach ($candidates as [$candidate, $file]) {
                try {
                    $path = $candidate;
                    if ($file) {
                        $path = $candidate === '' ? false : realpath($candidate);
                        if ($path === false || !is_file($path)) {
                            throw new \RuntimeException('expected a path to a regular library file');
                        }
                    }
                    // Verify the ABI handshake before resolving remaining symbols.
                    $handshake = \FFI::cdef(self::ABI_DECLARATION, $path);
                    if ($file && PHP_OS_FAMILY === 'Darwin') { self::checkDyldFile($handshake, $path, 'openxcvr_unified_abi_version'); }
                    self::checkAbiVersion($handshake);
                    // cdef resolves the declared symbols before returning.
                    $library = \FFI::cdef(self::DECLARATIONS . Generated\Types::DIRECT_AREA_DECLARATIONS, $path);
                    if ($file && PHP_OS_FAMILY === 'Darwin') { self::checkDyldFile($library, $path); }
                    return self::$library = $library;
                } catch (\Throwable $e) {
                    $failures[] = var_export($candidate, true) . ': ' . $e->getMessage();
                    $lastError = $e;
                }
            }
        }
        $source = $override === false ? 'discovery' : 'OPENXCVR_UNIFIED_LIBRARY=' . var_export($override, true);
        throw self::$failure = new LibraryNotFoundError(
            "Cannot load openxcvr_unified ($source): " . implode('; ', $failures) .
            ". Run cargo build -p openxcvr-unified --release, then point OPENXCVR_UNIFIED_LIBRARY at target/release/$name;" .
            ' or install with -DOPENXCVR_C_UNIFIED=ON. FFI must be enabled for the CLI or preloaded (ffi.enable).', 0, $lastError);
    }

    private static function candidates(string $name): iterable
    {
        yield [dirname(__DIR__, 2) . '/native/' . $name, true];
        if (PHP_OS_FAMILY === 'Darwin') {
            // A bare dlopen name on macOS can search the current directory.
            yield ["@rpath/$name", false];
            yield ["/usr/local/lib/$name", false];
            yield ["/usr/lib/$name", false];
        } elseif (PHP_OS_FAMILY === 'Windows') {
            // FFI uses LoadLibrary; do not give it a bare name on Windows.
            $directories = [dirname(PHP_BINARY), ...explode(PATH_SEPARATOR, getenv('PATH') ?: '')];
            foreach ($directories as $directory) {
                if (preg_match('~^(?:[a-z]:/|//)~i', str_replace('\\', '/', $directory))) {
                    yield [$directory . '/' . $name, true];
                }
            }
        } else {
            yield [$name, false];
        }
    }
    private static function checkAbiVersion(\FFI $library): void
    {
        $actual = $library->openxcvr_unified_abi_version();
        if ($actual !== self::EXPECTED_ABI_VERSION) {
            throw new \RuntimeException(
                'ABI version mismatch: expected ' . self::EXPECTED_ABI_VERSION . ", got $actual."
            );
        }
    }

    private static function checkDyldFile(\FFI $library, string $path, string $symbolName = 'openxcvr_unified_open_path'): void
    {
        // DYLD_LIBRARY_PATH can substitute even for an absolute path.
        $loader = \FFI::cdef('typedef struct { const char *filename; void *base; const char *symbol; void *address; } image_info;
                            int dladdr(const void *, image_info *);');
        $info = $loader->new('image_info');
        $symbol = \FFI::cast('void *', $library->$symbolName);
        if (!$loader->dladdr($symbol, \FFI::addr($info))) {
            throw new \RuntimeException('cannot identify the library mapped by dyld');
        }
        $rawFilename = $info->filename;
        if ($rawFilename === null) {
            throw new \RuntimeException('cannot identify the library mapped by dyld');
        }
        if ($rawFilename instanceof \FFI\CData) {
            if (\FFI::isNull($rawFilename)) {
                throw new \RuntimeException('cannot identify the library mapped by dyld');
            }
            $filename = \FFI::string($rawFilename);
        } elseif (is_string($rawFilename)) {
            $filename = $rawFilename;
        } else {
            throw new \RuntimeException('cannot identify the library mapped by dyld');
        }
        $requested = @stat($path);
        $actual = @stat($filename);
        if ($requested === false || $actual === false || $requested['dev'] !== $actual['dev'] || $requested['ino'] !== $actual['ino']) {
            throw new \RuntimeException('dyld mapped a different library: ' . $filename);
        }
    }

    public static function error(string $json, ?\Throwable $previous = null): XcvrError
    {
        $e = Decode::object(JsonReader::parse($json), ['kind', 'message'], ['subject']);
        return new XcvrError(Decode::text($e->kind), isset($e->subject) ? Decode::text($e->subject) : null, Decode::text($e->message), $previous);
    }
    /** Every returned string is freed, including errors and empty strings. */
    public static function string(\FFI $ffi, \FFI\CData $pointer, \FFI\CData $len): string
    {
        try { return \FFI::isNull($pointer) ? '' : \FFI::string($pointer, $len->cdata); }
        finally { $ffi->openxcvr_unified_string_free($pointer); }
    }
    /** Diagnose non-JSON entry points and release their optional owned errors. */
    public static function check(\FFI $ffi, int $status, \FFI\CData $error, ?\Throwable $previous = null): void
    {
        try {
            if ($status === 0) { return; }
            if (\FFI::isNull($error)) { throw XcvrError::invalidRequest("Native status $status without error details."); }
            $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            $ffi->openxcvr_unified_error_to_json($error, \FFI::addr($json), \FFI::addr($len));
            throw self::error(self::string($ffi, $json, $len), $previous);
        } finally { $ffi->openxcvr_unified_error_free($error); }
    }
    public static function options(\FFI $ffi, bool $assume, bool $acknowledge): \FFI\CData
    {
        $opts = $ffi->new('openxcvr_unified_options');
        $opts->size = \FFI::sizeof($opts); $opts->assume_nearest_revision = $assume;
        $opts->acknowledge_startup_interrupt = $acknowledge;
        return $opts;
    }
    public static function textArgument(string $value): string
    {
        if (str_contains($value, "\0")) { throw XcvrError::invalidRequest('Text contains NUL.'); }
        return $value;
    }
    public static function unsigned(int $value, int $max, int $min = 0): int
    {
        if ($value < $min || $value > $max) { throw XcvrError::invalidRequest("Integer must be in $min..$max."); }
        return $value;
    }
    public static function openDirect(\FFI $ffi, string $call, array $args, bool $assume, bool $acknowledge, string $type = 'xcvr'): \FFI\CData
    {
        $options = self::options($ffi, $assume, $acknowledge);
        $out = $ffi->new('openxcvr_unified_' . $type . ' *');
        $error = $ffi->new('openxcvr_unified_error *');
        $symbol = 'openxcvr_unified_open_' . $call;
        $status = $ffi->$symbol(...[...$args, \FFI::addr($options), \FFI::addr($out), \FFI::addr($error)]);
        self::check($ffi, $status, $error);
        return $out;
    }
    /** @return array holding the input array and its borrowed byte/label buffers */
    public static function pages(\FFI $ffi, array $pages): array
    {
        $count = self::unsigned(count($pages), 257, 1);
        $parts = $ffi->new("openxcvr_unified_page_input[$count]");
        $buffers = [];
        $i = 0;
        foreach ($pages as $label => $data) {
            if (!is_string($label) || !is_string($data)) { throw XcvrError::invalidRequest('Expected page labels and byte strings.'); }
            $label = self::bytes($ffi, self::textArgument($label) . "\0");
            $bytes = self::bytes($ffi, $data);
            $buffers[] = $label;
            $buffers[] = $bytes;
            $parts[$i]->label = $ffi->cast('char *', \FFI::addr($label[0]));
            $parts[$i]->bytes->data = \FFI::addr($bytes[0]);
            $parts[$i]->bytes->len = strlen($data);
            ++$i;
        }
        return [$parts, $buffers];
    }
    public static function bytes(\FFI $ffi, string $data): \FFI\CData
    {
        $buf = $ffi->new('uint8_t[' . max(1, strlen($data)) . ']');
        if ($data !== '') { \FFI::memcpy($buf, $data, strlen($data)); }
        return $buf;
    }
    private const DECLARATIONS = <<<'C'
typedef struct openxcvr_unified_xcvr openxcvr_unified_xcvr;
typedef struct openxcvr_unified_step openxcvr_unified_step;
typedef struct openxcvr_unified_procedure openxcvr_unified_procedure;
typedef struct openxcvr_unified_error openxcvr_unified_error;
typedef struct openxcvr_unified_control_plan openxcvr_unified_control_plan;
typedef struct { size_t size; bool assume_nearest_revision; bool acknowledge_startup_interrupt; } openxcvr_unified_options;
typedef struct openxcvr_unified_live_transport openxcvr_unified_live_transport;
typedef struct { const uint8_t *data; size_t len; } openxcvr_unified_bytes;
typedef struct { const char *label; openxcvr_unified_bytes bytes; } openxcvr_unified_page_input;
typedef struct { size_t size; uint8_t slave_addr; uint8_t page; uint8_t bank; uint8_t offset; size_t len; } openxcvr_unified_read_request;
uint32_t openxcvr_unified_abi_version(void);
int32_t openxcvr_unified_open_path(const char *, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_bytes(const uint8_t *, size_t, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_pages(const openxcvr_unified_page_input *, size_t, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_eeprom(const char *, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_i2c(uint32_t, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_i2c_path(const char *, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_kmod(uint32_t, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_eeprom_transport(const char *, const openxcvr_unified_options *, openxcvr_unified_live_transport **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_i2c_transport(uint32_t, const openxcvr_unified_options *, openxcvr_unified_live_transport **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_i2c_path_transport(const char *, const openxcvr_unified_options *, openxcvr_unified_live_transport **, openxcvr_unified_error **);
int32_t openxcvr_unified_read_field_json(openxcvr_unified_xcvr *, const char *, uint16_t, char **, size_t *);
int32_t openxcvr_unified_begin_field(const openxcvr_unified_xcvr *, const char *, uint16_t, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_read_field_clearing_json(openxcvr_unified_xcvr *, const char *, uint16_t, char **, size_t *);
int32_t openxcvr_unified_begin_field_clearing(const openxcvr_unified_xcvr *, const char *, uint16_t, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_read_raw_page_json(openxcvr_unified_xcvr *, uint8_t, const char *, char **, size_t *);
int32_t openxcvr_unified_begin_raw_page(const openxcvr_unified_xcvr *, uint8_t, const char *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_read_raw_page_clearing_json(openxcvr_unified_xcvr *, uint8_t, const char *, char **, size_t *);
int32_t openxcvr_unified_begin_raw_page_clearing(const openxcvr_unified_xcvr *, uint8_t, const char *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_read_family_json(openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_begin_family(const openxcvr_unified_xcvr *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_read_family_clearing_json(openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_begin_family_clearing(const openxcvr_unified_xcvr *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_transport_read(openxcvr_unified_live_transport *, uint8_t, uint8_t, uint8_t, uint8_t, uint8_t *, size_t, openxcvr_unified_error **);
int32_t openxcvr_unified_transport_write(openxcvr_unified_live_transport *, uint8_t, uint8_t, uint8_t, uint8_t, const uint8_t *, size_t, openxcvr_unified_error **);
void openxcvr_unified_transport_close(openxcvr_unified_live_transport *);
void openxcvr_unified_close(openxcvr_unified_xcvr *);
int32_t openxcvr_unified_get_standard_json(const openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_read_summary_json(openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_get_value_json(openxcvr_unified_xcvr *, int32_t, char **, size_t *);
int32_t openxcvr_unified_check_support_json(openxcvr_unified_xcvr *, int32_t, char **, size_t *);
int32_t openxcvr_unified_list_capabilities_json(openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_error_to_json(const openxcvr_unified_error *, char **, size_t *);
void openxcvr_unified_error_free(openxcvr_unified_error *);
void openxcvr_unified_string_free(char *);
int32_t openxcvr_unified_plan_control(openxcvr_unified_xcvr *, int32_t, uint16_t, uint8_t, openxcvr_unified_control_plan **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_control(const openxcvr_unified_xcvr *, int32_t, uint16_t, uint8_t, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_finish_control(openxcvr_unified_step *, openxcvr_unified_control_plan **, openxcvr_unified_error **);
int32_t openxcvr_unified_control_plan_to_json(const openxcvr_unified_control_plan *, char **, size_t *);
int32_t openxcvr_unified_control_plan_check(const openxcvr_unified_control_plan *, const openxcvr_unified_bytes *, size_t, bool *, openxcvr_unified_error **);
void openxcvr_unified_control_plan_free(openxcvr_unified_control_plan *);
int32_t openxcvr_unified_begin_firmware_update(const openxcvr_unified_xcvr *, const uint8_t *, size_t, openxcvr_unified_procedure **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_select_application(const openxcvr_unified_xcvr *, uint8_t, const uint16_t *, size_t, openxcvr_unified_procedure **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_diagnostics(const openxcvr_unified_xcvr *, const uint16_t *, size_t, openxcvr_unified_procedure **, openxcvr_unified_error **);
int32_t openxcvr_unified_procedure_next_json(const openxcvr_unified_procedure *, char **, size_t *);
int32_t openxcvr_unified_procedure_report(openxcvr_unified_procedure *, int32_t, const uint8_t *, size_t, uint64_t, openxcvr_unified_error **);
void openxcvr_unified_procedure_free(openxcvr_unified_procedure *);
int32_t openxcvr_unified_begin_open(const openxcvr_unified_options *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_summary(const openxcvr_unified_xcvr *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_latched_flags(const openxcvr_unified_xcvr *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_read_area(const openxcvr_unified_xcvr *, int32_t, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_get_value(const openxcvr_unified_xcvr *, int32_t, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_check_support(const openxcvr_unified_xcvr *, int32_t, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_begin_list_capabilities(const openxcvr_unified_xcvr *, openxcvr_unified_step **, openxcvr_unified_error **);
int32_t openxcvr_unified_step_next(openxcvr_unified_step *, openxcvr_unified_read_request *, bool *, openxcvr_unified_error **);
int32_t openxcvr_unified_step_supply(openxcvr_unified_step *, const uint8_t *, size_t, openxcvr_unified_error **);
int32_t openxcvr_unified_step_supply_failure(openxcvr_unified_step *, const char *, openxcvr_unified_error **);
int32_t openxcvr_unified_finish_open(openxcvr_unified_step *, openxcvr_unified_xcvr **, char **, size_t *, openxcvr_unified_error **);
int32_t openxcvr_unified_finish_json(openxcvr_unified_step *, char **, size_t *, openxcvr_unified_error **);
void openxcvr_unified_step_free(openxcvr_unified_step *);
C;
}
