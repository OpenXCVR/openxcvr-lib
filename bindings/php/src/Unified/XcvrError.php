<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

class XcvrError extends \RuntimeException
{
    public function __construct(public readonly string $kind, public readonly ?string $subject, string $message, ?\Throwable $previous = null)
    {
        parent::__construct($message, 0, $previous);
    }
    public static function invalidData(string $message): self { return new self('invalid_data', null, $message); }
    public static function invalidRequest(string $message): self { return new self('invalid_request', null, $message); }
}
