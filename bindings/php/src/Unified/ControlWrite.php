<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** One caller-executed write at the exact transport coordinates. */
final readonly class ControlWrite
{
    public function __construct(
        public int $slave_addr, public int $page, public int $bank, public int $offset,
        public int $len, public string $bytes,
    ) {}
    /** @internal */
    public static function fromValue(mixed $value): self
    {
        $v = Decode::object($value, ['slave_addr', 'page', 'bank', 'offset', 'len', 'bytes']);
        return new self(Decode::count($v->slave_addr, 255), Decode::count($v->page, 255),
            Decode::count($v->bank, 255), Decode::count($v->offset, 255), Decode::count($v->len, 65535),
            RawPage::hexBytes($v->bytes));
    }
    public function toJson(): array { return [...get_object_vars($this), 'bytes' => bin2hex($this->bytes)]; }
}
