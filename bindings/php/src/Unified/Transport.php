<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

/** Caller-owned I/O. Return exactly $length bytes. No callback enters native code. */
interface Transport
{
    public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string;
}
