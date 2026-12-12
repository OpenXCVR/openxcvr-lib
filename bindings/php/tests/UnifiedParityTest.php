<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;
use Openxcvr\Unified\{CanonicalJson, Transport, Xcvr, XcvrError};
use Openxcvr\Unified\Generated\Value;

/**
 * Unified golden parity against the Rust core's canonical-JSON corpus under
 * tests/golden/unified (written by tools/regen-unified-goldens.sh, never
 * edited). Each case opens the same capture through this wrapper and compares
 * the canonical serialization of typed identity, media and health - or of the typed open
 * error - byte for byte. No core JSON is passed through: a wrapper that drops,
 * renames or reinterprets a member fails here.
 *
 * Corpus rule, shared with the Rust generator: every capture opens strictly,
 * except an SFF capture whose compliance byte is 0x00 (unspecified), which
 * opens only with assumeNearestRevision; a refused strict open contributes its
 * typed unknown_revision error instead of an area result.
 */
final class UnifiedParityTest extends TestCase
{
    private const FAMILIES = ['cmis', 'sff-8636', 'sff-8472'];
    private static function root(): string { return dirname(__DIR__, 3); }

    protected function setUp(): void
    {
        $library = getenv('OPENXCVR_UNIFIED_LIBRARY') ?: (getenv('CARGO_TARGET_DIR') ?: self::root() . '/target') . '/release/libopenxcvr_unified.so';
        self::assertFileExists($library, 'cargo build -p openxcvr-unified --release; set OPENXCVR_UNIFIED_LIBRARY to that library');
        putenv('OPENXCVR_UNIFIED_LIBRARY=' . $library);
    }

    private static function captureSuffix(string $family): string
    {
        return $family === 'sff-8472' ? '.a0h.bin' : '.lower.bin';
    }

    private static function revisionByte(string $family, string $stem): int
    {
        $suffix = self::captureSuffix($family);
        $offset = $family === 'sff-8472' ? 94 : 1;
        $data = file_get_contents(self::root() . '/tests/fixtures/' . $family . '/' . $stem . $suffix);
        if ($data === false || strlen($data) <= $offset) { throw new \RuntimeException('fixture too short'); }
        return ord($data[$offset]);
    }

    private static function open(string $family, string $stem): Xcvr
    {
        // 0x00 is a defined "unspecified compliance" code in both SFF
        // families: decoding it needs the explicit opt-in, never a silent one.
        $assume = $family !== 'cmis' && self::revisionByte($family, $stem) === 0;
        return Xcvr::openPath(self::root() . '/tests/fixtures/' . $family . '/' . $stem, $assume);
    }

    /** @return iterable<string, array{string, string}> */
    public static function corpus(): iterable
    {
        foreach (self::FAMILIES as $family) {
            $suffix = self::captureSuffix($family);
            $files = glob(self::root() . '/tests/fixtures/' . $family . '/*' . $suffix);
            self::assertNotEmpty($files, "$family: no parity fixtures");
            foreach ($files as $path) {
                $stem = basename($path, $suffix);
                yield "$family/$stem" => [$family, $stem];
            }
        }
    }

    private static function assertGolden(string $path, mixed $typed): void
    {
        self::assertFileExists($path);
        self::assertSame(file_get_contents($path), CanonicalJson::encode($typed), $path);
    }

    private static function assertNoGolden(string $path): void
    {
        self::assertFalse(file_exists($path) || is_link($path), "$path: unexpected golden");
    }

    #[DataProvider('corpus')]
    public function testGoldenParity(string $family, string $stem): void
    {
        $prefix = self::root() . "/tests/golden/unified/$family/$stem";
        try {
            $h = self::open($family, $stem);
        } catch (XcvrError $e) {
            self::assertSame('unknown_revision', $e->kind);
            $typed = ['kind' => $e->kind, 'message' => $e->getMessage()];
            if ($e->subject !== null) { $typed['subject'] = $e->subject; }
            self::assertGolden($prefix . '.open-error.json', $typed);
            self::assertNoGolden($prefix . '.identity.json');
            self::assertNoGolden($prefix . '.media.json');
            self::assertNoGolden($prefix . '.health.json');
            self::assertNoGolden($prefix . '.status.json');
            self::assertNoGolden($prefix . '.latched_flags.json');
            self::assertNoGolden($prefix . '.summary.json');
            self::assertNoGolden($prefix . '.monitoring.json');
            self::assertNoGolden($prefix . '.firmware.json');
            return;
        }
        try {
            self::assertNoGolden($prefix . '.open-error.json');
            self::assertGolden($prefix . '.identity.json', $h->identity()->toJson());
            self::assertGolden($prefix . '.media.json', $h->media()->toJson());
            try {
                self::assertGolden($prefix . '.health.json', $h->health()->toJson());
            } catch (XcvrError $e) {
                self::assertSame('unsupported', $e->kind);
                self::assertGolden($prefix . '.health.json', ['kind' => $e->kind,
                    'message' => $e->getMessage(), 'subject' => $e->subject]);
            }
            foreach (['status' => 'status', 'latched_flags' => 'latchedFlags', 'monitoring' => 'vdm', 'firmware' => 'firmware', 'summary' => 'summary'] as $area => $call) {
                try {
                    $value = $h->$call()->toJson();
                } catch (XcvrError $e) {
                    self::assertContains($e->kind, ['unsupported', 'not_supplied', 'state_changing_read', 'invalid_data']);
                    $value = ['kind' => $e->kind, 'message' => $e->getMessage()];
                    if ($e->subject !== null) { $value['subject'] = $e->subject; }
                }
                self::assertGolden($prefix . '.' . $area . '.json', $value);
            }
        } finally {
            $h->close();
        }
    }

    public function testNamedLatchedFlagsThroughTheCallbackStepper(): void
    {
        $stem = self::root() . '/tests/fixtures/sff-8636/synthetic-sff8636-rev2-12';
        $bytes = file_get_contents($stem . '.lower.bin') . file_get_contents($stem . '.page-00h.bin');
        $transport = new class($bytes) implements Transport {
            public array $reads = [];
            public function __construct(private readonly string $bytes) {}
            public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string
            {
                $this->reads[] = [$slaveAddr, $page, $bank, $offset, $length];
                return substr($this->bytes, $offset, $length);
            }
        };
        $h = Xcvr::openTransport($transport);
        try {
            $transport->reads = [];
            try {
                $h->status();
                self::fail('Passive status must refuse Rx LOS.');
            } catch (XcvrError $e) {
                self::assertSame('state_changing_read', $e->kind);
            }
            foreach ($transport->reads as [$address, $page, $bank, $offset, $length]) {
                self::assertSame([0x50, 0, 0], [$address, $page, $bank]);
                self::assertTrue($offset > 2 || $offset + $length <= 2, 'No startup acknowledgment.');
                self::assertTrue(
                    in_array($offset, [0, 1, 93], true) || $offset >= 194,
                    'Passive refusal must only read passive advertisements (id, revision, override, options).'
                );
            }
            $transport->reads = [];
            self::assertGolden(self::root() . '/tests/golden/unified/sff-8636/synthetic-sff8636-rev2-12.latched_flags.json',
                $h->latchedFlags()->toJson());
            foreach ($transport->reads as [$address, $page, $bank, $offset, $length]) {
                self::assertSame([0x50, 0, 0], [$address, $page, $bank]);
                self::assertTrue($offset > 2 || $offset + $length <= 2, 'No startup acknowledgment.');
                self::assertTrue($offset === 1 || ($offset >= 3 && $offset + $length <= 15) || $offset >= 194);
            }
        } finally {
            $h->close();
        }
    }

    public function testSummaryThroughTheCallbackStepper(): void
    {
        $stem = 'sff-8636/finisar-ftlc9551repm-100g-sr4';
        $path = self::root() . '/tests/fixtures/' . $stem;
        $bytes = file_get_contents($path . '.lower.bin') . file_get_contents($path . '.page-00h.bin');
        $page02 = str_repeat("\0", 128) . file_get_contents($path . '.page-02h.bin');
        $transport = new class([0 => $bytes, 2 => $page02]) implements Transport {
            public array $counts = [];
            public function __construct(private readonly array $pages) {}
            public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string
            {
                TestCase::assertSame([0x50, 0], [$slaveAddr, $bank]);
                foreach (range($offset, $offset + $length - 1) as $byte) {
                    $key = "$page:$byte";
                    $this->counts[$key] = ($this->counts[$key] ?? 0) + 1;
                }
                return substr($this->pages[$page], $offset, $length);
            }
        };
        $h = Xcvr::openTransport($transport);
        try {
            $transport->counts = [];
            self::assertGolden(self::root() . '/tests/golden/unified/' . $stem . '.summary.json', $h->summary()->toJson());
            self::assertSame([1], array_values(array_unique($transport->counts)));
            foreach (range(2, 21) as $byte) { self::assertArrayNotHasKey("0:$byte", $transport->counts); }
        } finally {
            $h->close();
        }
    }

    public function testHealthNamedLaneRecordAndMember(): void
    {
        $h = self::open('cmis', 'fboss-cmis-5-3-osfp-800g-zr');
        try {
            $lanes = $h->health()->rx_power_dbm_health;
            self::assertCount(1, $lanes);
            self::assertEquals($lanes, $h->get('rx_power_dbm_health')->value);
            $bounds = $h->get('rx_power_dbm_health.high_alarm')->value;
            self::assertCount(1, $bounds);
            self::assertSame($lanes[0]->lane, $bounds[0]->lane);
            self::assertEquals($lanes[0]->value->high_alarm, $bounds[0]->value);
        } finally { $h->close(); }
    }

    public function testClassicApplicationListFromRealCmis4(): void
    {
        $h = self::open('cmis', 'fboss-cmis-4-0-osfp-2x400g-dr4');
        try {
            $named = $h->get('applications');
            $apps = $h->media()->applications;
            self::assertSame(0x40, $named->standard->reported_revision);
            self::assertEquals($apps, $named->value);
            foreach ($apps as $app) {
                self::assertInstanceOf(\Openxcvr\Unified\Generated\Applications::class, $app);
            }
            self::assertSame([[0x50, 0x1c, 4, 4], [0x4c, 0x14, 1, 1], [0x52, 0x56, 8, 8]],
                array_map(static fn($a) => [$a->host_interface_code, $a->media_interface_code,
                    $a->host_lane_count, $a->media_lane_count], $apps));
        } finally { $h->close(); }
    }

    public function testAdvertisedMaxPower(): void
    {
        $h = self::open('cmis', 'fboss-cmis-4-0-osfp-2x400g-dr4');
        try {
            self::assertSame(17.0, $h->get('max_power_w')->value);
            self::assertSame(17.0, $h->media()->max_power_w);
        } finally { $h->close(); }
        $q = self::open('sff-8636', 'synthetic-sff8636-rev2-12');
        try {
            self::assertFalse(property_exists($q->media()->toJson()->values, 'max_power_w'));
            try { $q->get('max_power_w'); self::fail('Unreported power accepted.'); }
            catch (XcvrError $e) { self::assertSame('not_supplied', $e->kind); }
        } finally { $q->close(); }
    }

    public function testSfpReachesInTypedMedia(): void
    {
        // Independent Rev 12.4 §§6.1–6.6 witnesses, not generated fixture goldens.
        foreach ([
            0 => '{"om1":90,"om2":130,"om3":1340,"om4":440,"smf":26000}',
            4 => '{"cable_additional":60,"cable_supported":44,"om1":90,"om2":130}',
            8 => '{"cable_actual":44,"cable_additional":60,"om1":90,"om2":130}',
        ] as $cable => $expected) {
            $a0 = array_fill(0, 128, 0);
            [$a0[0], $a0[1], $a0[2], $a0[6], $a0[8]] = [3, 4, $cable ? 0x21 : 7, $cable ? 0 : 1, $cable];
            array_splice($a0, 14, 6, [26, 255, 13, 9, 44, 0x86]);
            $a0[63] = array_sum(array_slice($a0, 0, 63)) & 255;
            $a0[94] = $a0[95] = 9;
            $h = Xcvr::openBytes(pack('C*', ...$a0));
            try {
                $media = $h->media();
                self::assertSame('12.4', $media->standard->decoded_revision);
                self::assertNotNull($media->reach);
                self::assertSame($expected, CanonicalJson::encode($media->reach->toJson()), "cable $cable");
            } finally { $h->close(); }
        }
    }

    public function testCountAboveTwo53RecoversExactBinary64Integer(): void
    {
        // The canonical spelling 1152921504606847000 denotes 2**60 on the
        // wire, and re-encoding keeps the wire spelling.
        $wire = '{"concept":"date_code.year","standard":{"assumed":false,"decoded_revision":"5.3","family":"cmis","reported_revision":83},"value":1152921504606847000}';
        $value = Value::fromJson($wire);
        self::assertSame(1152921504606846976, $value->value);
        self::assertSame($wire, CanonicalJson::encode($value->toJson()));
        // 2**53+1 has no binary64 value of its own; the exact value of 2**60
        // is not the canonical spelling. Neither is silently rounded.
        foreach (['9007199254740993', '1152921504606846976'] as $literal) {
            $bad = str_replace('1152921504606847000', $literal, $wire);
            try { Value::fromJson($bad); self::fail('Non-canonical count accepted.'); }
            catch (XcvrError $e) { self::assertSame('invalid_data', $e->kind); }
        }
    }
}
