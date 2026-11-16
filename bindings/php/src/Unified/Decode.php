<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\{Types, Dbm, Enumerated, Lane};

/** Internal strict shape decoder; vocabulary descriptors are generated. */
final class Decode
{
    /** Top-level entry only: JSON text is parsed, a parsed value passes through. Nested members never come here. */
    public static function node(mixed $value): mixed { return is_string($value) ? JsonReader::parse($value) : $value; }
    public static function object(mixed $obj, array $required, array $optional = []): \stdClass
    {
        if (!$obj instanceof \stdClass || array_diff($required, array_keys((array)$obj)) || array_diff(array_keys((array)$obj), $required, $optional)) {
            throw XcvrError::invalidData('Unknown, missing or mistyped JSON member.');
        }
        return $obj;
    }
    public static function text(mixed $value): string
    {
        if (!is_string($value) || !preg_match('//u', $value)) { throw XcvrError::invalidData('Expected UTF-8 text.'); }
        return $value;
    }
    public static function flag(mixed $value): bool
    {
        if (!is_bool($value)) { throw XcvrError::invalidData('Expected boolean.'); }
        return $value;
    }
    /** PHP limit: counts above PHP_INT_MAX are invalid_data, never floats.
     * Above 2^53, recover the exact binary64 integer from its canonical spelling,
     * not json_decode's potentially different decimal integer (e.g. 2^60).
     */
    public static function count(mixed $value, int $max = PHP_INT_MAX): int
    {
        $literal = $value instanceof JsonNumber ? $value->literal : (is_int($value) ? (string)$value : '');
        if (!preg_match('/^(0|[1-9][0-9]*)$/D', $literal)) { throw XcvrError::invalidData('Expected non-negative integer literal.'); }
        $number = (float)$literal;
        // Decide on the literal, not its float: 2^53+1 rounds to 2^53 but is
        // not a binary64 integer, so it must fail the canonical-spelling check.
        if (strlen($literal) > 16 || (int)$literal > 9007199254740992) {
            if ($number >= (float)PHP_INT_MAX || CanonicalJson::number($number) !== $literal) { throw XcvrError::invalidData('Over-range or non-canonical binary64 count (PHP_INT_MAX limit).'); }
            $value = (int)$number;
        } else { $value = (int)$literal; }
        if ($value > $max) { throw XcvrError::invalidData('Count out of range.'); }
        return $value;
    }
    public static function quantity(mixed $value): float
    {
        if ($value instanceof JsonNumber) { $value = (float)$value->literal; }
        if ((!is_float($value) && !is_int($value)) || !is_finite((float)$value)) { throw XcvrError::invalidData('Expected finite quantity.'); }
        return (float)$value;
    }
    public static function array(mixed $value): array
    {
        if (!is_array($value) || !array_is_list($value)) { throw XcvrError::invalidData('Expected JSON array.'); }
        return $value;
    }
    public static function value(mixed $value, array $spec): mixed
    {
        if ($spec['lane'] ?? false) {
            unset($spec['lane']);
            return array_map(function ($v) use ($spec) { self::object($v, ['lane', 'value']); return new Lane(self::count($v->lane, 65535), self::value($v->value, $spec)); }, self::array($value));
        }
        if ($spec['list'] ?? false) {
            unset($spec['list']);
            return array_map(fn($v) => self::value($v, $spec), self::array($value));
        }
        return match ($spec['kind']) {
            'text' => self::text($value), 'count' => self::count($value), 'flag' => self::flag($value),
            'quantity' => self::quantity($value), 'dbm' => Dbm::fromValue($value),
            'enumeration' => self::enumeration($value, $spec['enum']),
            'record' => $spec['class']::fromValue($value),
            default => throw XcvrError::invalidData('Unknown value type.'),
        };
    }
    private static function enumeration(mixed $value, string $enum): Enumerated
    {
        $v = Enumerated::fromValue($value);
        if ($v->unified !== null && !in_array($v->unified, Types::ENUMERATIONS[$enum], true)) { throw XcvrError::invalidData('Unknown enumeration value.'); }
        return $v;
    }
    public static function encode(mixed $value): mixed
    {
        if (is_object($value) && method_exists($value, 'toJson')) { return $value->toJson(); }
        if (is_array($value)) { return array_map(self::encode(...), $value); }
        return $value;
    }
}
