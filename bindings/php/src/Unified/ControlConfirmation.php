<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** One passive read with a masked expected value. */
final readonly class ControlConfirmation
{
    public function __construct(
        public int $slave_addr, public int $page, public int $bank, public int $offset,
        public int $len, public int $mask, public int $expected,
    ) {}
    /** @internal */
    public static function fromValue(mixed $value): self
    {
        $v = Decode::object($value, ['slave_addr', 'page', 'bank', 'offset', 'len', 'mask', 'expected']);
        return new self(Decode::count($v->slave_addr, 255), Decode::count($v->page, 255),
            Decode::count($v->bank, 255), Decode::count($v->offset, 255), Decode::count($v->len, 65535),
            Decode::count($v->mask, 255), Decode::count($v->expected, 255));
    }
    public function toJson(): array { return get_object_vars($this); }
}
