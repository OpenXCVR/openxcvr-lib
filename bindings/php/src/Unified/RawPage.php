<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\Standard;

final readonly class RawPage
{
    public function __construct(public Standard $standard, public int $bank, public string $page, public int $offset,
        public string $bytes, public array $write_only, public array $effects) {}

    /** @internal Decode the core's hexadecimal bytes. */
    public static function hexBytes(mixed $value): string
    {
        $value = Decode::text($value);
        if (strlen($value) % 2 !== 0 || preg_match('/[^0-9a-f]/', $value)) { throw XcvrError::invalidData('Expected lowercase hex bytes.'); }
        return hex2bin($value);
    }
    public static function fromJson(mixed $input): self
    {
        $v = Decode::object(Decode::node($input), ['standard', 'bank', 'page', 'offset', 'bytes', 'write_only', 'effects']);
        $masks = array_map(function ($bits) {
            $bits = Decode::object($bits, ['offset', 'mask']);
            return ['offset' => Decode::count($bits->offset, 255), 'mask' => Decode::count($bits->mask, 255)];
        }, Decode::array($v->write_only));
        return new self(Standard::fromValue($v->standard), Decode::count($v->bank, 255), Decode::text($v->page),
            Decode::count($v->offset, 255), self::hexBytes($v->bytes), $masks, array_map(Decode::text(...), Decode::array($v->effects)));
    }
    public function toJson(): array
    {
        return ['standard' => $this->standard->toJson(), 'bank' => $this->bank, 'page' => $this->page, 'offset' => $this->offset,
            'bytes' => bin2hex($this->bytes), 'write_only' => $this->write_only, 'effects' => $this->effects];
    }
}
