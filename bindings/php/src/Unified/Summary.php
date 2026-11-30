<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\{Standard, Identity, Media, Readings, Health, Status};

/** Available passive areas, acquired as one operation. */
final readonly class Summary
{
    private const AREAS = [
        'identity' => Identity::class, 'media' => Media::class,
        'readings' => Readings::class, 'health' => Health::class, 'status' => Status::class,
    ];

    public function __construct(
        public Standard $standard,
        public ?Identity $identity = null,
        public ?Media $media = null,
        public ?Readings $readings = null,
        public ?Health $health = null,
        public ?Status $status = null,
    ) {
        foreach (self::AREAS as $name => $_) {
            if ($this->$name !== null && $this->$name->standard != $standard) {
                throw XcvrError::invalidData("Summary $name uses a different standard.");
            }
        }
    }

    public static function fromJson(mixed $input): self
    {
        $obj = Decode::object(Decode::node($input), ['standard'], array_keys(self::AREAS));
        $areas = [];
        foreach (self::AREAS as $name => $type) {
            if (property_exists($obj, $name)) { $areas[$name] = $type::fromValue($obj->$name); }
        }
        return new self(Standard::fromValue($obj->standard), ...$areas);
    }

    public function toJson(): \stdClass
    {
        $obj = (object)['standard' => $this->standard->toJson()];
        foreach (self::AREAS as $name => $_) {
            if ($this->$name !== null) { $obj->$name = $this->$name->toJson(); }
        }
        return $obj;
    }
}
