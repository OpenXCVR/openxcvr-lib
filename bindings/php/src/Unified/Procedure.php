<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** Caller-driven procedure; no operation here calls a transport or a clock. */
final class Procedure
{
    private const WRITTEN = 1, READ = 2, WAITED = 3, FAILED = 4;

    /** @internal The returned procedure owns the supplied native pointer. */
    public function __construct(private \FFI $ffi, private ?\FFI\CData $handle) {}
    private function __clone() {}

    /** Read the current tagged action without advancing. Missing max_ns means no upper bound. */
    public function nextAction(): array
    {
        $pointer = $this->requireOpen();
        $ffi = $this->ffi;
        $json = $ffi->new('char *');
        $len = $ffi->new('size_t');
        $status = $ffi->openxcvr_unified_procedure_next_json($pointer, \FFI::addr($json), \FFI::addr($len));
        $text = Native::string($ffi, $json, $len);
        if ($status !== 0) { throw Native::error($text); }
        return json_decode($text, true, 512, JSON_THROW_ON_ERROR);
    }

    public function reportWrite(int $elapsedNs): void { $this->report(self::WRITTEN, null, $elapsedNs); }
    public function reportRead(string $bytes, int $elapsedNs): void { $this->report(self::READ, $bytes, $elapsedNs); }
    public function reportWait(int $elapsedNs): void { $this->report(self::WAITED, null, $elapsedNs); }
    public function reportFailure(string $message, int $elapsedNs): void { $this->report(self::FAILED, $message, $elapsedNs); }

    private function report(int $kind, ?string $bytes, int $elapsedNs): void
    {
        $pointer = $this->requireOpen();
        $ffi = $this->ffi;
        $error = $ffi->new('openxcvr_unified_error *');
        $data = $bytes === null ? null : Native::bytes($ffi, $bytes);
        $status = $ffi->openxcvr_unified_procedure_report($pointer, $kind, $data, strlen($bytes ?? ''), Native::unsigned($elapsedNs, PHP_INT_MAX), \FFI::addr($error));
        Native::check($ffi, $status, $error);
    }

    private function requireOpen(): \FFI\CData
    {
        return $this->handle ?? throw XcvrError::invalidRequest('Procedure is closed.');
    }

    public function close(): void
    {
        if ($this->handle !== null) {
            $this->ffi->openxcvr_unified_procedure_free($this->handle);
            $this->handle = null;
        }
    }

    public function __destruct() { $this->close(); }
}
