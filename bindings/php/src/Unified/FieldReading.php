<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\Standard;

final readonly class FieldReading
{
    public function __construct(public Standard $standard, public string $name, public ?int $lane,
        public array $value, public ?string $unit, public array $location, public string $raw) {}

    public static function fromJson(mixed $input): self
    {
        $v = Decode::object(Decode::node($input), ['standard', 'name', 'lane', 'value', 'unit', 'location', 'raw']);
        $value = Decode::object($v->value, ['kind', 'value']);
        $kind = Decode::text($value->kind);
        $data = match ($kind) {
            'scaled' => Decode::quantity($value->value), 'raw' => Decode::count($value->value),
            'text' => Decode::text($value->value), 'bytes' => RawPage::hexBytes($value->value),
            default => throw XcvrError::invalidData('Unknown field value kind.'),
        };
        $location = Decode::object($v->location, ['page_id', 'page', 'bank', 'offset', 'len', 'bit_offset', 'bit_width']);
        return new self(Standard::fromValue($v->standard), Decode::text($v->name), $v->lane === null ? null : Decode::count($v->lane, 65535),
            ['kind' => $kind, 'value' => $data], $v->unit === null ? null : Decode::text($v->unit),
            ['page_id' => Decode::text($location->page_id), 'page' => Decode::text($location->page),
                'bank' => Decode::count($location->bank, 255), 'offset' => Decode::count($location->offset, 255),
                'len' => Decode::count($location->len, 65535), 'bit_offset' => Decode::count($location->bit_offset, 255),
                'bit_width' => Decode::count($location->bit_width, 65535)], RawPage::hexBytes($v->raw));
    }
    public function toJson(): array
    {
        $value = $this->value;
        if ($value['kind'] === 'bytes') { $value['value'] = bin2hex($value['value']); }
        return ['standard' => $this->standard->toJson(), 'name' => $this->name, 'lane' => $this->lane, 'value' => $value,
            'unit' => $this->unit, 'location' => $this->location, 'raw' => bin2hex($this->raw)];
    }
}
