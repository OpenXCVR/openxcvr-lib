<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use Openxcvr\Unified\{Xcvr, XcvrError, CanonicalJson, LiveTransport, Native, Transport};
use Openxcvr\OpenxcvrDecoder;
use PHPUnit\Framework\TestCase;

final class UnifiedTransportTest extends TestCase
{
    public function testNamedReadsAndDecoderPages(): void
    {
        $stem = dirname(__DIR__, 3) . '/tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved';
        $h = Xcvr::openPath($stem, acknowledgeStartupInterrupt: true);
        try {
            self::assertSame("\x53", $h->field('cmis_revision')->raw);
            try { $h->rawPage(0, 'lower'); self::fail('Passive lower read succeeded'); }
            catch (XcvrError $error) { self::assertSame('state_changing_read', $error->kind); }
            self::assertSame(file_get_contents($stem . '.lower.bin'), $h->rawPageClearing(0, 'lower')->bytes);
        } finally { $h->close(); }
        $qsfp = Xcvr::openPath(dirname(__DIR__, 3) . '/tests/fixtures/sff-8636/synthetic-sff8636-rev2-12');
        try {
            $decoded = OpenxcvrDecoder::decodeSff8636(...$qsfp->familyClearing()->decoderArguments());
            self::assertSame($qsfp->identity()->vendor_name, $decoded['identity']['vendor_name']);
        } finally { $qsfp->close(); }
    }

    public function testCloneThrows(): void
    {
        $stem = dirname(__DIR__, 3) . '/tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved';
        $h = Xcvr::openPath($stem);
        try {
            try { clone $h; self::fail('Cloning an Xcvr succeeded'); }
            catch (\Error $error) {
                $message = $error->getMessage();
                self::assertStringContainsString('private', $message);
                self::assertStringContainsString('Openxcvr\\Unified\\Xcvr::__clone()', $message);
            }
        } finally { $h->close(); }
    }
    public function testOptionsMarshallingAcknowledgeStartupInterrupt(): void
    {
        // Native::options is the marshalling helper Native::openDirect passes
        // to every native open, including the i2c, eeprom and kmod opens.
        $ffi = Native::library();
        $default = Native::options($ffi, false, false);
        self::assertSame(\FFI::sizeof($default), $default->size);
        self::assertFalse($default->assume_nearest_revision);
        self::assertFalse($default->acknowledge_startup_interrupt);
        $acknowledged = Native::options($ffi, false, true);
        self::assertTrue($acknowledged->acknowledge_startup_interrupt);
        self::assertFalse($acknowledged->assume_nearest_revision);
    }
    public function testNotReadyErrorJsonDecodesToNotReadyKind(): void
    {
        $error = Native::error('{"kind":"not_ready","message":"module is not ready"}');
        self::assertSame('not_ready', $error->kind);
    }
    public function testLiveEepromTransport(): void
    {
        if (PHP_OS_FAMILY !== 'Linux') { self::markTestSkipped('Linux EEPROM file transport'); }
        $path = tempnam(sys_get_temp_dir(), 'task31-');
        $a0 = file_get_contents(dirname(__DIR__, 3) . '/tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin');
        file_put_contents($path, str_pad($a0, 512, "\0"));
        try {
            $h = Xcvr::openEeprom($path);
            self::assertSame('sff-8472', $h->standard()->family);
            $h->close();
            $t = LiveTransport::openEeprom($path);
            self::assertSame($a0[94], $t->read(0xa0, 0, 0, 94, 1));
            $t->write(0xa2, 0, 0, 42, "\x12\x34");
            self::assertSame("\x12\x34", substr(file_get_contents($path), 298, 2));
            $t->close();
        } finally { unlink($path); }
    }
    public function testLowLevelCanonicalParity(): void
    {
        $root = dirname(__DIR__, 3);
        foreach ([
            ['cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved', 'module_state_changed_flag', 'lower'],
            ['sff-8636/synthetic-sff8636-rev2-12', 'data_not_ready', 'lower'],
            ['sff-8472/synthetic-sff8472-rev12-5', 'vendor_name', 'a2h'],
        ] as [$fixture, $field, $page]) {
            $h = Xcvr::openPath("$root/tests/fixtures/$fixture");
            try {
                foreach ([
                    ['field', fn() => $h->field($field)], ['field_clearing', fn() => $h->fieldClearing($field)],
                    ['raw_page', fn() => $h->rawPage(0, $page)], ['raw_page_clearing', fn() => $h->rawPageClearing(0, $page)],
                    ['family', fn() => $h->family()], ['family_clearing', fn() => $h->familyClearing()],
                ] as [$method, $call]) {
                    try { $value = $call(); }
                    catch (XcvrError $error) {
                        $value = ['kind' => $error->kind, 'message' => $error->getMessage()];
                        if ($error->subject !== null) { $value['subject'] = $error->subject; }
                    }
                    self::assertSame(file_get_contents("$root/tests/golden/unified/$fixture.$method.json"), CanonicalJson::encode($value), "$fixture/$method");
                }
            } finally { $h->close(); }
        }
    }

    public function testLabelledBytesAndSuppliedSteps(): void
    {
        $stem = dirname(__DIR__, 3) . '/tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved';
        $lower = file_get_contents($stem . '.lower.bin');
        $page00 = file_get_contents($stem . '.page-00h.bin');
        $capture = Xcvr::openBytes(['page-00h' => $page00, 'lower' => $lower], acknowledgeStartupInterrupt: true);
        self::assertNotEmpty($capture->identity()->vendor_name);
        self::assertSame($lower, $capture->rawPageClearing(0, 'lower')->bytes);
        $capture->close();

        $transport = new class($lower) implements Transport {
            public array $reads = [];
            public int $writes = 0;
            public function __construct(private string $lower) {}
            public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string
            {
                $this->reads[] = [$offset, $length];
                return substr($this->lower, $offset, $length);
            }
            public function write(int $slaveAddr, int $page, int $bank, int $offset, string $bytes): void { ++$this->writes; }
        };
        $h = Xcvr::openTransport($transport, acknowledgeStartupInterrupt: true);
        try {
            $transport->reads = [];
            try { $h->field('module_state_changed_flag'); self::fail('Passive read succeeded'); }
            catch (XcvrError $error) { self::assertSame('state_changing_read', $error->kind); }
            self::assertSame([], $transport->reads);
            self::assertSame($lower[8], $h->fieldClearing('module_state_changed_flag')->raw);
            self::assertSame([[1, 1], [8, 1]], $transport->reads);
            self::assertSame($lower, $h->rawPageClearing(0, 'lower')->bytes);
            self::assertSame(0, $transport->writes);
        } finally { $h->close(); }
    }

}
