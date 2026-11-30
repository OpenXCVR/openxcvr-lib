<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** An independently owned raw Linux transport. Only an explicit write sends data. */
final class LiveTransport implements Transport
{
    private function __construct(private \FFI $ffi, private ?\FFI\CData $handle) {}

    public static function openI2c(int|string $bus, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        $ffi = Native::library();
        return new self($ffi, Native::openDirect($ffi, is_int($bus) ? 'i2c_transport' : 'i2c_path_transport',
            [is_int($bus) ? Native::unsigned($bus, 0xffffffff) : Native::textArgument($bus)], $assumeNearestRevision, $acknowledgeStartupInterrupt, 'live_transport'));
    }
    public static function openEeprom(string $path, bool $assumeNearestRevision = false, bool $acknowledgeStartupInterrupt = false): self
    {
        $ffi = Native::library();
        return new self($ffi, Native::openDirect($ffi, 'eeprom_transport', [Native::textArgument($path)], $assumeNearestRevision, $acknowledgeStartupInterrupt, 'live_transport'));
    }
    public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string
    {
        $length = Native::unsigned($length, 256, 1);
        $buffer = $this->ffi->new("uint8_t[$length]");
        $this->transfer('read', $slaveAddr, $page, $bank, $offset, $buffer, $length);
        return \FFI::string($buffer, $length);
    }
    public function write(int $slaveAddr, int $page, int $bank, int $offset, string $data): void
    {
        $this->transfer('write', $slaveAddr, $page, $bank, $offset, Native::bytes($this->ffi, $data), strlen($data));
    }
    private function transfer(string $op, int $slave, int $page, int $bank, int $offset, \FFI\CData $data, int $len): void
    {
        if ($this->handle === null) { throw XcvrError::invalidRequest('Transport is closed.'); }
        $coords = array_map(fn(int $n) => Native::unsigned($n, 255), [$slave, $page, $bank, $offset]);
        $symbol = 'openxcvr_unified_transport_' . $op;
        $error = $this->ffi->new('openxcvr_unified_error *');
        $status = $this->ffi->$symbol(...[$this->handle, ...$coords, $data, $len, \FFI::addr($error)]);
        Native::check($this->ffi, $status, $error);
    }
    public function close(): void
    {
        if ($this->handle !== null) {
            $this->ffi->openxcvr_unified_transport_close($this->handle);
            $this->handle = null;
        }
    }
    private function __clone() {}
    public function __destruct() { $this->close(); }
}
