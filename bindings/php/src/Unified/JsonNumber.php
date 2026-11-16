<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** Internal lossless JSON number token, before shape-specific decoding. */
final readonly class JsonNumber
{
    public function __construct(public string $literal) {}
}
