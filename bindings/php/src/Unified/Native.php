<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** Lazy, sticky native loader and ownership helpers. No FFI callbacks exist. */
final class Native
{
    private static ?\FFI $library = null;
    private static ?LibraryNotFoundError $failure = null;
    public static function library(): \FFI
    {
        if (self::$failure !== null) { throw self::$failure; }
        if (self::$library !== null) { return self::$library; }
        $path = getenv('OPENXCVR_UNIFIED_LIBRARY');
        $path = $path !== false && $path !== '' ? $path : (PHP_OS_FAMILY === 'Darwin' ? 'libopenxcvr_unified.dylib' : 'libopenxcvr_unified.so');
        try {
            if (!extension_loaded('ffi')) { throw new \RuntimeException('FFI extension is missing'); }
            return self::$library = \FFI::cdef(self::DECLARATIONS . \Openxcvr\Unified\Generated\Types::DIRECT_AREA_DECLARATIONS, $path);
        } catch (\Throwable $e) {
            self::$failure = new LibraryNotFoundError(
                "Cannot load unified library $path: " . $e->getMessage() .
                '. Build: cargo build -p openxcvr-unified --release; then OPENXCVR_UNIFIED_LIBRARY=.../target/release/libopenxcvr_unified.so' .
                ' (libopenxcvr_unified.dylib on macOS). FFI must be enabled for the CLI or preloaded (ffi.enable).', 0, $e);
            throw self::$failure;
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
    public static function check(\FFI $ffi, int $status, \FFI\CData $error): void
    {
        try {
            if ($status === 0) { return; }
            if (\FFI::isNull($error)) { throw XcvrError::invalidRequest("Native status $status without error details."); }
            $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            $ffi->openxcvr_unified_error_to_json($error, \FFI::addr($json), \FFI::addr($len));
            throw self::error(self::string($ffi, $json, $len));
        } finally { $ffi->openxcvr_unified_error_free($error); }
    }
    public static function options(\FFI $ffi, bool $assume): \FFI\CData
    {
        $opts = $ffi->new('openxcvr_unified_options');
        $opts->size = \FFI::sizeof($opts); $opts->assume_nearest_revision = $assume;
        return $opts;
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
typedef struct openxcvr_unified_error openxcvr_unified_error;
typedef struct { size_t size; bool assume_nearest_revision; } openxcvr_unified_options;
typedef struct { size_t size; uint8_t slave_addr; uint8_t page; uint8_t bank; uint8_t offset; size_t len; } openxcvr_unified_read_request;
int32_t openxcvr_unified_open_path(const char *, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
int32_t openxcvr_unified_open_bytes(const uint8_t *, size_t, const openxcvr_unified_options *, openxcvr_unified_xcvr **, openxcvr_unified_error **);
void openxcvr_unified_close(openxcvr_unified_xcvr *);
int32_t openxcvr_unified_get_standard_json(const openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_read_summary_json(openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_get_value_json(openxcvr_unified_xcvr *, int32_t, char **, size_t *);
int32_t openxcvr_unified_check_support_json(openxcvr_unified_xcvr *, int32_t, char **, size_t *);
int32_t openxcvr_unified_list_capabilities_json(openxcvr_unified_xcvr *, char **, size_t *);
int32_t openxcvr_unified_error_to_json(const openxcvr_unified_error *, char **, size_t *);
void openxcvr_unified_error_free(openxcvr_unified_error *);
void openxcvr_unified_string_free(char *);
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
