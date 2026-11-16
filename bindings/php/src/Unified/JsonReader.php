<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** Strict JSON parser: preserves number spellings and refuses duplicate keys. */
final class JsonReader
{
    private int $offset = 0;
    private function __construct(private string $text) {}
    public static function parse(string $text): mixed
    {
        if (!preg_match('//u', $text)) { throw XcvrError::invalidData('Invalid UTF-8 JSON.'); }
        $reader = new self($text);
        $value = $reader->value(0);
        $reader->space();
        if ($reader->offset !== strlen($text)) { throw XcvrError::invalidData('Trailing JSON.'); }
        return $value;
    }
    private function space(): void
    {
        $this->offset += strspn($this->text, " \n\r\t", $this->offset);
    }
    private function take(string $token): bool
    {
        $this->space();
        if (substr($this->text, $this->offset, strlen($token)) !== $token) { return false; }
        $this->offset += strlen($token);
        return true;
    }
    private function string(): string
    {
        $this->space();
        if (!preg_match('/\G"(?:[^"\\\\\x00-\x1f]|\\\\(?:["\\\\\/bfnrt]|u[0-9a-fA-F]{4}))*"/u', $this->text, $m, 0, $this->offset)) {
            throw XcvrError::invalidData('Invalid JSON string.');
        }
        $this->offset += strlen($m[0]);
        try { return json_decode($m[0], false, 512, JSON_THROW_ON_ERROR); }
        catch (\JsonException $e) { throw XcvrError::invalidData($e->getMessage()); }
    }
    private function value(int $depth): mixed
    {
        if ($depth > 128) { throw XcvrError::invalidData('JSON nesting limit.'); }
        $this->space();
        if ($this->take('{')) {
            $obj = new \stdClass();
            if ($this->take('}')) { return $obj; }
            do {
                $key = $this->string();
                if (str_starts_with($key, "\0")) { throw XcvrError::invalidData('Unrepresentable PHP object member.'); }
                if (property_exists($obj, $key)) { throw XcvrError::invalidData('Duplicate JSON member.'); }
                if (!$this->take(':')) { throw XcvrError::invalidData('Expected colon.'); }
                $obj->$key = $this->value($depth + 1);
            } while ($this->take(','));
            if (!$this->take('}')) { throw XcvrError::invalidData('Expected object end.'); }
            return $obj;
        }
        if ($this->take('[')) {
            $items = [];
            if ($this->take(']')) { return $items; }
            do { $items[] = $this->value($depth + 1); } while ($this->take(','));
            if (!$this->take(']')) { throw XcvrError::invalidData('Expected array end.'); }
            return $items;
        }
        if (($this->text[$this->offset] ?? '') === '"') { return $this->string(); }
        foreach (['true' => true, 'false' => false, 'null' => null] as $literal => $value) {
            if ($this->take($literal)) { return $value; }
        }
        if (preg_match('/\G-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?/', $this->text, $m, 0, $this->offset)) {
            $this->offset += strlen($m[0]);
            return new JsonNumber($m[0]);
        }
        throw XcvrError::invalidData('Invalid JSON value.');
    }
}
