<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** RFC 8785 / ECMAScript binary64 serialization, independent of FFI. */
final class CanonicalJson
{
    public static function encode(mixed $value): string
    {
        if (is_object($value) && method_exists($value, 'toJson')) { $value = $value->toJson(); }
        if ($value === null) { return 'null'; }
        if (is_bool($value)) { return $value ? 'true' : 'false'; }
        if (is_int($value) || is_float($value)) {
            if (is_int($value) && abs((float)$value) >= 9007199254740992.0 && (int)(float)$value !== $value) {
                throw XcvrError::invalidData('Integer is not exactly representable as binary64.');
            }
            return self::number((float)$value);
        }
        if (is_string($value)) { return self::text($value); }
        if (is_array($value) && array_is_list($value)) {
            return '[' . implode(',', array_map(self::encode(...), $value)) . ']';
        }
        if ($value instanceof \stdClass || is_array($value)) {
            $members = (array)$value;
            $keys = array_keys($members);
            usort($keys, fn($a, $b) => strcmp(self::utf16((string)$a), self::utf16((string)$b)));
            $out = [];
            foreach ($keys as $key) { $out[] = self::text((string)$key) . ':' . self::encode($members[$key]); }
            return '{' . implode(',', $out) . '}';
        }
        throw XcvrError::invalidData('Not a JSON value.');
    }
    private static function text(string $value): string
    {
        try { return json_encode($value, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_LINE_TERMINATORS); }
        catch (\JsonException $e) { throw XcvrError::invalidData($e->getMessage()); }
    }
    private static function utf16(string $value): string
    {
        // No mbstring/iconv dependency: JSON validates UTF-8, then code units
        // are built explicitly so supplementary characters sort as surrogates.
        self::text($value);
        $out = '';
        for ($i = 0, $n = strlen($value); $i < $n;) {
            $a = ord($value[$i++]);
            if ($a < 128) { $cp = $a; }
            else {
                $count = $a < 224 ? 1 : ($a < 240 ? 2 : 3);
                $cp = $a & (127 >> ($count + 1));
                for ($j = 0; $j < $count; ++$j) { $cp = ($cp << 6) | (ord($value[$i++]) & 63); }
            }
            if ($cp > 65535) { $cp -= 65536; $out .= pack('n', 0xd800 + ($cp >> 10)); $cp = 0xdc00 + ($cp & 1023); }
            $out .= pack('n', $cp);
        }
        return $out;
    }
    public static function number(float $value): string
    {
        if (!is_finite($value)) { throw XcvrError::invalidData('Non-finite JSON number.'); }
        if ($value == 0.0) { return '0'; }
        // Zend's dtoa shortest-roundtrip conversion supplies nearest/ties-even
        // digits; apply ECMAScript's fixed/scientific notation boundaries.
        $previous = ini_get('serialize_precision');
        ini_set('serialize_precision', '-1');
        try { $short = json_encode(abs($value), JSON_THROW_ON_ERROR); }
        finally { ini_set('serialize_precision', $previous); }
        $parts = preg_split('/[eE]/', $short);
        $mantissa = $parts[0];
        $exp = isset($parts[1]) ? (int)$parts[1] : 0;
        $point = strpos($mantissa, '.');
        $point = $point === false ? strlen($mantissa) : $point;
        $digits = str_replace('.', '', $mantissa);
        $exp += $point - 1;
        $leading = strlen($digits) - strlen(ltrim($digits, '0'));
        $digits = rtrim(ltrim($digits, '0'), '0');
        $exp -= $leading;
        if ($exp < -6 || $exp >= 21) {
            $out = $digits[0] . (strlen($digits) > 1 ? '.' . substr($digits, 1) : '') . 'e' . ($exp >= 0 ? '+' : '') . $exp;
        } else {
            $point = $exp + 1;
            if ($point <= 0) { $out = '0.' . str_repeat('0', -$point) . $digits; }
            elseif ($point >= strlen($digits)) { $out = $digits . str_repeat('0', $point - strlen($digits)); }
            else { $out = substr($digits, 0, $point) . '.' . substr($digits, $point); }
        }
        return ($value < 0 ? '-' : '') . $out;
    }
}
