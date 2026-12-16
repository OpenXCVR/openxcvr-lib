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

    public static function openPath(string $path, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        return self::openDirect('path', [Native::textArgument($path)], $assumeNearestRevision, $acknowledgeStartupInterrupt);
    }
    /** Accept a flat byte string or a map keyed by capture labels. */
    public static function openBytes(string|array $data, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        $ffi = Native::library();
        if (is_array($data)) {
            [$parts, $buffers] = Native::pages($ffi, $data);
            $out = Native::openDirect($ffi, 'pages', [$parts, count($data)], $assumeNearestRevision, $acknowledgeStartupInterrupt);
        } else {
            $out = Native::openDirect($ffi, 'bytes', [Native::bytes($ffi, $data), strlen($data)], $assumeNearestRevision, $acknowledgeStartupInterrupt);
        }
        return new self($ffi, $out);
    }
    public static function openI2c(int|string $bus, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        return self::openDirect(is_int($bus) ? 'i2c' : 'i2c_path',
            [is_int($bus) ? Native::unsigned($bus, 0xffffffff) : Native::textArgument($bus)], $assumeNearestRevision, $acknowledgeStartupInterrupt);
    }
    public static function openEeprom(string $path, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        return self::openDirect('eeprom', [Native::textArgument($path)], $assumeNearestRevision, $acknowledgeStartupInterrupt);
    }
    public static function openKmod(int $port, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        return self::openDirect('kmod', [Native::unsigned($port, 0xffffffff)], $assumeNearestRevision, $acknowledgeStartupInterrupt);
    }
    private static function openDirect(string $call, array $args, bool $assume, bool $acknowledge): self
    {
        $ffi = Native::library();
        return new self($ffi, Native::openDirect($ffi, $call, $args, $assume, $acknowledge));
    }
    public static function openTransport(Transport $t, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        $ffi = Native::library(); $opts = Native::options($ffi, $assumeNearestRevision, $acknowledgeStartupInterrupt);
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
    public function field(string $name, ?int $lane = null): FieldReading { return $this->readField('read_field', $name, $lane); }
    public function fieldClearing(string $name, ?int $lane = null): FieldReading { return $this->readField('read_field_clearing', $name, $lane); }
    private function readField(string $call, string $name, ?int $lane): FieldReading
    {
        return FieldReading::fromJson($this->query($call, arguments: [Native::textArgument($name), $lane === null ? 0 : Native::unsigned($lane, 65535, 1)]));
    }
    public function rawPage(int $bank, string $page): RawPage { return $this->readRawPage('read_raw_page', $bank, $page); }
    public function rawPageClearing(int $bank, string $page): RawPage { return $this->readRawPage('read_raw_page_clearing', $bank, $page); }
    private function readRawPage(string $call, int $bank, string $page): RawPage
    {
        return RawPage::fromJson($this->query($call, arguments: [Native::unsigned($bank, 255), Native::textArgument($page)]));
    }
    public function family(): PageSet { return PageSet::fromJson($this->query('read_family')); }
    public function familyClearing(): PageSet { return PageSet::fromJson($this->query('read_family_clearing')); }
    private function planControl(int $concept, int $lane, bool $on): ControlPlan
    {
        return $this->guarded(function () use ($concept, $lane, $on) {
            $ffi = $this->ffi;
            $out = $ffi->new('openxcvr_unified_control_plan *');
            $error = $ffi->new('openxcvr_unified_error *');
            if ($this->transport === null) {
                Native::check($ffi, $ffi->openxcvr_unified_plan_control($this->handle, $concept, $lane, $on ? 1 : 0, \FFI::addr($out), \FFI::addr($error)), $error);
            } else {
                $step = $ffi->new('openxcvr_unified_step *');
                Native::check($ffi, $ffi->openxcvr_unified_begin_control($this->handle, $concept, $lane, $on ? 1 : 0, \FFI::addr($step), \FFI::addr($error)), $error);
                try {
                    $previous = null;
                    self::drive($ffi, $step, $this->transport, $previous);
                    Native::check($ffi, $ffi->openxcvr_unified_finish_control($step, \FFI::addr($out), \FFI::addr($error)), $error, $previous);
                } finally { $ffi->openxcvr_unified_step_free($step); }
            }
            return ControlPlan::fromNative($ffi, $out);
        });
    }
    /** Plan an external update; accepting new firmware before Commit belongs to the caller. */
    public function planFirmwareUpdate(string $image): Procedure
    {
        return $this->beginProcedure('firmware_update', [Native::bytes($this->ffi, $image), strlen($image)]);
    }

    /** @param list<int> $lanes Contiguous one-based lanes. */
    public function planSelectApplication(int $application, array $lanes): Procedure
    {
        return $this->beginProcedure('select_application', [Native::unsigned($application, 255), ...$this->procedureLanes($lanes)]);
    }

    /** @param list<int> $lanes Distinct one-based lanes. */
    public function planDiagnostics(array $lanes): Procedure
    {
        return $this->beginProcedure('diagnostics', $this->procedureLanes($lanes));
    }

    private function procedureLanes(array $lanes): array
    {
        $lanes = array_values($lanes);
        $data = $this->ffi->new('uint16_t[' . max(1, count($lanes)) . ']');
        foreach ($lanes as $i => $lane) { $data[$i] = Native::unsigned($lane, 65535); }
        return [$data, count($lanes)];
    }

    private function beginProcedure(string $name, array $args): Procedure
    {
        return $this->guarded(function () use ($name, $args) {
            $ffi = $this->ffi;
            $out = $ffi->new('openxcvr_unified_procedure *');
            $error = $ffi->new('openxcvr_unified_error *');
            $call = 'openxcvr_unified_begin_' . $name;
            $status = $ffi->$call($this->handle, ...[...$args, \FFI::addr($out), \FFI::addr($error)]);
            Native::check($ffi, $status, $error);
            return new Procedure($ffi, $out);
        });
    }

    private function readArea(string $area): string { return $this->query('read_area', null, $area); }

    /** Internal raw bytes also used to prove typed round trips, not a second encoder. */
    private function query(string $operation, ?string $concept = null, ?string $area = null, array $arguments = []): string
    {
        return $this->guarded(function () use ($operation, $concept, $area, $arguments) {
            $code = $concept === null ? null : (Types::CONCEPT_CODES[$concept] ?? throw XcvrError::invalidRequest('Unknown concept: ' . $concept));
            $ffi = $this->ffi; $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            if ($this->transport === null || $operation === 'get_standard') {
                if ($operation === 'read_area') {
                    $call = 'openxcvr_unified_read_' . Types::AREA_CALLS[$area] . '_json';
                    // A vocabulary-declared but not implemented area has no direct
                    // C symbol yet. Use the same Rust operation through steps.
                    if (!array_key_exists($area, Types::DIRECT_AREA_CALLS)) { return $this->stepQuery($operation, $code, $area, $arguments); }
                } else { $call = 'openxcvr_unified_' . $operation . '_json'; }
                $args = [$this->handle, ...$arguments];
                if ($code !== null) { $args[] = $code; }
                $status = $ffi->$call(...[...$args, \FFI::addr($json), \FFI::addr($len)]);
                $text = Native::string($ffi, $json, $len);
                if ($status !== 0) { throw Native::error($text); }
                return $text;
            }
            return $this->stepQuery($operation, $code, $area, $arguments);
        });
    }
    private function stepQuery(string $operation, ?int $code, ?string $area, array $arguments): string
    {
        $ffi = $this->ffi; $step = $ffi->new('openxcvr_unified_step *'); $err = $ffi->new('openxcvr_unified_error *');
        $args = [$this->handle, ...$arguments];
        if ($operation === 'read_area' && $area === 'latched_flags') { $operation = 'latched_flags'; }
        if ($operation !== 'read_area' && str_starts_with($operation, 'read_')) { $operation = substr($operation, 5); }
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
    private function __clone() {}
    public function close(): void
    {
        if ($this->busy) { throw XcvrError::invalidRequest('Handle is busy; close is forbidden.'); }
        if ($this->handle === null) { return; }
        $this->guarded(function () { $this->ffi->openxcvr_unified_close($this->handle); $this->handle = null; $this->transport = null; });
    }
    public function __destruct() { if (!$this->busy && $this->handle !== null) { $this->close(); } }
}
