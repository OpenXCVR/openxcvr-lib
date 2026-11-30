<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\Standard;

/** Ordered writes and confirmation reads. The caller alone executes them. */
final readonly class ControlPlan
{
    /** @param list<ControlWrite> $writes @param list<ControlConfirmation> $confirmations */
    private function __construct(
        private \FFI $ffi, private \FFI\CData $native,
        public string $area, public string $concept, public Standard $standard,
        public array $writes, public array $confirmations,
    ) {}

    /** @internal Consumes the native owner, including on failure. */
    public static function fromNative(\FFI $ffi, \FFI\CData $native): self
    {
        try {
            $json = $ffi->new('char *'); $len = $ffi->new('size_t');
            $status = $ffi->openxcvr_unified_control_plan_to_json($native, \FFI::addr($json), \FFI::addr($len));
            $text = Native::string($ffi, $json, $len);
            if ($status !== 0) { throw Native::error($text); }
            $v = Decode::object(JsonReader::parse($text), ['area', 'concept', 'standard', 'writes', 'confirmations']);
            return new self($ffi, $native, Decode::text($v->area), Decode::text($v->concept),
                Standard::fromValue($v->standard),
                array_map(ControlWrite::fromValue(...), Decode::array($v->writes)),
                array_map(ControlConfirmation::fromValue(...), Decode::array($v->confirmations)));
        } catch (\Throwable $error) {
            $ffi->openxcvr_unified_control_plan_free($native);
            throw $error;
        }
    }

    public function toJson(): array
    {
        return ['area' => $this->area, 'concept' => $this->concept, 'standard' => $this->standard->toJson(),
            'writes' => array_map(fn(ControlWrite $w) => $w->toJson(), $this->writes),
            'confirmations' => array_map(fn(ControlConfirmation $c) => $c->toJson(), $this->confirmations)];
    }

    /** Check one byte string per confirmation, in order, without I/O. @param list<string> $readback */
    public function check(array $readback): bool
    {
        if (!array_is_list($readback)) { throw XcvrError::invalidRequest('Readback must be an ordered list.'); }
        $ffi = $this->ffi; $count = count($readback);
        $spans = $count === 0 ? null : $ffi->new("openxcvr_unified_bytes[$count]");
        $buffers = [];
        foreach ($readback as $i => $bytes) {
            if (!is_string($bytes)) { throw XcvrError::invalidRequest('Readback must contain byte strings.'); }
            $buf = Native::bytes($ffi, $bytes);
            $buffers[] = $buf;
            $spans[$i]->data = \FFI::addr($buf[0]);
            $spans[$i]->len = strlen($bytes);
        }
        $confirmed = $ffi->new('bool'); $error = $ffi->new('openxcvr_unified_error *');
        Native::check($ffi, $ffi->openxcvr_unified_control_plan_check($this->native, $spans, $count, \FFI::addr($confirmed), \FFI::addr($error)), $error);
        return $confirmed->cdata;
    }

    private function __clone() {}
    public function __destruct() { $this->ffi->openxcvr_unified_control_plan_free($this->native); }
}
