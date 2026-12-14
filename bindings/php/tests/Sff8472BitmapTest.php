<?php

declare(strict_types=1);

namespace Openxcvr\Tests;

use Openxcvr\Generated\PageA2hDiagnosticsBase;
use Openxcvr\OpenxcvrDecoder;
use PHPUnit\Framework\TestCase;

class Sff8472BitmapTest extends TestCase
{
    public function testWideBitmapsAndFacadeAutoload(): void
    {
        $a2h = str_repeat("\0", 256);
        $a2h = substr_replace($a2h, "\x01\x02\x83\x04\x05\x06\xAA\xBB", 60, 8);
        $a2h = substr_replace($a2h, "\x80\x00\x00\x01", 71, 4);
        $page = PageA2hDiagnosticsBase::decode($a2h);
        self::assertSame(0x010283040506, $page->signalIntegrityControlAdvertisement);
        self::assertSame(0x80000001, $page->enhancedControlRegisters);

        $a0h = str_repeat("\0", 256);
        $a0h[92] = "\x40"; // Digital diagnostics implemented.
        $a2h[96] = "\x19";
        $decoded = OpenxcvrDecoder::decodeSff8472($a0h, $a2h);
        self::assertSame('ok', $decoded['decode_status']);
        self::assertSame(25.0, $decoded['monitoring']['module_temperature_c']);
    }
}
