<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\{AreaMethods, Types, Standard, Value, Capability, Capabilities};

/** Caller-directed unified API. Decoders and generated classes need no FFI. */
final class Xcvr
{
    use AreaMethods;
    private bool $busy = false;
    private function __construct(private \FFI $ffi, private ?\FFI\CData $handle, private ?Transport $transport = null) {}

    public static function openPath(string $path, bool $assumeNearestRevision = false): self
    {
        if (str_contains($path, "\0")) { throw XcvrError::invalidRequest('Path contains NUL.'); }
        return self::openDirect($path, false, $assumeNearestRevision);
    }
    public static function openBytes(string $data, bool $assumeNearestRevision = false): self
    {
        return self::openDirect($data, true, $assumeNearestRevision);
    }
    private static function openDirect(string $data, bool $bytes, bool $assume): self
    {
        $ffi = Native::library(); $opts = Native::options($ffi, $assume);
        $out = $ffi->new('openxcvr_unified_xcvr *'); $err = $ffi->new('openxcvr_unified_error *');
        if ($bytes) {
            $buf = Native::bytes($ffi, $data);
            $status = $ffi->openxcvr_unified_open_bytes($buf, strlen($data), \FFI::addr($opts), \FFI::addr($out), \FFI::addr($err));
        } else { $status = $ffi->openxcvr_unified_open_path($data, \FFI::addr($opts), \FFI::addr($out), \FFI::addr($err)); }
        Native::check($ffi, $status, $err);
        return new self($ffi, $out);
    }
    public static function openTransport(Transport $t, bool $assumeNearestRevision = false): self
    {
        $ffi = Native::library(); $opts = Native::options($ffi, $assumeNearestRevision);
        $step = $ffi->new('openxcvr_unified_step *'); $err = $ffi->new('openxcvr_unified_error *');
        Native::check($ffi, $ffi->openxcvr_unified_begin_open(\FFI::addr($opts), \FFI::addr($step), \FFI::addr($err)), $err);
        try {
            $previous = null;
            self::drive($ffi, $step, $t, $previous);
            $out = $ffi->new('openxcvr_unified_xcvr *'); $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            $status = $ffi->openxcvr_unified_finish_open($step, \FFI::addr($out), \FFI::addr($json), \FFI::addr($len), \FFI::addr($err));
            $text = Native::string($ffi, $json, $len);
            Native::check($ffi, \FFI::isNull($err) ? 0 : $status, $err);
            if ($status !== 0) { throw Native::error($text, $previous); }
            return new self($ffi, $out, $t);
        } finally { $ffi->openxcvr_unified_step_free($step); }
    }
    private static function safeMessage(\Throwable $error): string
    {
        $message = get_class($error) . ': ' . $error->getMessage();
        $message = json_decode(json_encode($message, JSON_INVALID_UTF8_SUBSTITUTE | JSON_THROW_ON_ERROR), true, 512, JSON_THROW_ON_ERROR);
        $message = substr(str_replace("\0", '', $message), 0, 1024);
        while (!preg_match('//u', $message)) { $message = substr($message, 0, -1); }
        return $message;
    }
    private static function drive(\FFI $ffi, \FFI\CData $step, Transport $transport, ?\Throwable &$previous): void
    {
        $request = $ffi->new('openxcvr_unified_read_request'); $request->size = \FFI::sizeof($request);
        $done = $ffi->new('bool'); $err = $ffi->new('openxcvr_unified_error *');
        while (true) {
            Native::check($ffi, $ffi->openxcvr_unified_step_next($step, \FFI::addr($request), \FFI::addr($done), \FFI::addr($err)), $err);
            if ($done->cdata) { return; }
            try {
                $data = $transport->read($request->slave_addr, $request->page, $request->bank, $request->offset, $request->len);
                if (strlen($data) !== $request->len) { throw new \LengthException('Transport returned ' . strlen($data) . ' bytes; requested ' . $request->len . '.'); }
            } catch (\Throwable $error) {
                $previous = $error;
                Native::check($ffi, $ffi->openxcvr_unified_step_supply_failure($step, self::safeMessage($error), \FFI::addr($err)), $err);
                continue;
            }
            $buf = Native::bytes($ffi, $data);
            Native::check($ffi, $ffi->openxcvr_unified_step_supply($step, $buf, strlen($data), \FFI::addr($err)), $err);
        }
    }
    private function guarded(callable $operation): mixed
    {
        if ($this->busy) { throw XcvrError::invalidRequest('Handle is busy; re-entry and close are forbidden.'); }
        if ($this->handle === null) { throw XcvrError::invalidRequest('Handle is closed.'); }
        $this->busy = true;
        try { return $operation(); } finally { $this->busy = false; }
    }
    public function standard(): Standard { return Standard::fromJson($this->query('get_standard')); }
    public function summary(): Summary { return Summary::fromJson($this->query('read_summary')); }
    public function get(string $concept): Value { return Value::fromJson($this->query('get_value', $concept)); }
    public function supports(string $concept): Capability { return Capabilities::fromJson($this->query('check_support', $concept))->capabilities[0]; }
    public function capabilities(): Capabilities { return Capabilities::fromJson($this->query('list_capabilities')); }
    private function readArea(string $area): string { return $this->query('read_area', null, $area); }

    /** Internal raw bytes also used to prove typed round trips, not a second encoder. */
    private function query(string $operation, ?string $concept = null, ?string $area = null): string
    {
        return $this->guarded(function () use ($operation, $concept, $area) {
            $code = $concept === null ? null : (Types::CONCEPT_CODES[$concept] ?? throw XcvrError::invalidRequest('Unknown concept: ' . $concept));
            $ffi = $this->ffi; $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            if ($this->transport === null || $operation === 'get_standard') {
                if ($operation === 'read_area') {
                    $call = 'openxcvr_unified_read_' . Types::AREA_CALLS[$area] . '_json';
                    // A vocabulary-declared but not implemented area has no direct
                    // C symbol yet. Use the same Rust operation through steps.
                    if (!array_key_exists($area, Types::DIRECT_AREA_CALLS)) { return $this->stepQuery($operation, $code, $area); }
                } else { $call = 'openxcvr_unified_' . $operation . '_json'; }
                $args = [$this->handle];
                if ($code !== null) { $args[] = $code; }
                $status = $ffi->$call(...[...$args, \FFI::addr($json), \FFI::addr($len)]);
                $text = Native::string($ffi, $json, $len);
                if ($status !== 0) { throw Native::error($text); }
                return $text;
            }
            return $this->stepQuery($operation, $code, $area);
        });
    }
    private function stepQuery(string $operation, ?int $code, ?string $area): string
    {
        $ffi = $this->ffi; $step = $ffi->new('openxcvr_unified_step *'); $err = $ffi->new('openxcvr_unified_error *');
        $args = [$this->handle];
        if ($operation === 'read_summary') { $operation = 'summary'; }
        if ($operation === 'read_area' && $area === 'latched_flags') { $operation = 'latched_flags'; }
        if ($operation === 'read_area') { $args[] = Types::AREA_CODES[$area]; }
        elseif ($code !== null) { $args[] = $code; }
        $call = 'openxcvr_unified_begin_' . $operation;
        Native::check($ffi, $ffi->$call(...[...$args, \FFI::addr($step), \FFI::addr($err)]), $err);
        try {
            $previous = null;
            if ($this->transport !== null) { self::drive($ffi, $step, $this->transport, $previous); }
            else {
                // Currently unbound areas finish without reads; do not invent a
                // transport for a direct-opened handle.
                $r = $ffi->new('openxcvr_unified_read_request'); $r->size = \FFI::sizeof($r); $done = $ffi->new('bool');
                Native::check($ffi, $ffi->openxcvr_unified_step_next($step, \FFI::addr($r), \FFI::addr($done), \FFI::addr($err)), $err);
                if (!$done->cdata) { throw XcvrError::invalidRequest('Area requires a native direct call.'); }
            }
            $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            $status = $ffi->openxcvr_unified_finish_json($step, \FFI::addr($json), \FFI::addr($len), \FFI::addr($err));
            $text = Native::string($ffi, $json, $len);
            Native::check($ffi, \FFI::isNull($err) ? 0 : $status, $err);
            if ($status !== 0) { throw Native::error($text, $previous); }
            return $text;
        } finally { $ffi->openxcvr_unified_step_free($step); }
    }
    public function close(): void
    {
        if ($this->busy) { throw XcvrError::invalidRequest('Handle is busy; close is forbidden.'); }
        if ($this->handle === null) { return; }
        $this->guarded(function () { $this->ffi->openxcvr_unified_close($this->handle); $this->handle = null; $this->transport = null; });
    }
    public function __destruct() { if (!$this->busy && $this->handle !== null) { $this->close(); } }
}
