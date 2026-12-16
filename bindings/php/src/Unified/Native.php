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
        $path = $path !== false && $path !== '' ? $path : match (PHP_OS_FAMILY) {
            'Darwin' => 'libopenxcvr_unified.dylib',
            'Windows' => 'openxcvr_unified.dll',
            default => 'libopenxcvr_unified.so',
        };
        try {
            if (!extension_loaded('ffi')) { throw new \RuntimeException('FFI extension is missing'); }
            return self::$library = \FFI::cdef(self::DECLARATIONS . \Openxcvr\Unified\Generated\Types::DIRECT_AREA_DECLARATIONS, $path);
        } catch (\Throwable $e) {
            self::$failure = new LibraryNotFoundError(
                "Cannot load unified library $path: " . $e->getMessage() .
                '. Build: cargo build -p openxcvr-unified --release; then OPENXCVR_UNIFIED_LIBRARY=.../target/release/libopenxcvr_unified.so' .
                ' (libopenxcvr_unified.dylib on macOS, openxcvr_unified.dll on Windows). FFI must be enabled for the CLI or preloaded (ffi.enable).', 0, $e);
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
