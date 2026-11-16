<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\Standard;

/** Generated readonly records and areas share this vocabulary-neutral walk. */
abstract readonly class Record
{
    public const FIELDS = [];
    public const AREA = null;
    public static function fromJson(mixed $input): static
    {
        return static::fromValue(Decode::node($input));
    }
    /** @internal Decodes an already-parsed JSON value; a nested member is never re-parsed from a string. */
    public static function fromValue(mixed $obj): static
    {
        $args = [];
        if (static::AREA !== null) {
            Decode::object($obj, ['area', 'standard', 'values']);
            if ($obj->area !== static::AREA) { throw XcvrError::invalidData('Unexpected area.'); }
            $args[] = Standard::fromValue($obj->standard);
            $obj = $obj->values;
        }
        Decode::object($obj, [], array_keys(static::FIELDS));
        foreach (static::FIELDS as $name => $spec) {
            $args[] = property_exists($obj, $name) ? Decode::value($obj->$name, $spec) : null;
        }
        return new static(...$args);
    }
    public function toJson(): \stdClass
    {
        $values = new \stdClass();
        foreach (static::FIELDS as $name => $_) {
            if ($this->$name !== null) { $values->$name = Decode::encode($this->$name); }
        }
        return static::AREA === null ? $values : (object)['area' => static::AREA, 'standard' => $this->standard->toJson(), 'values' => $values];
    }
}
