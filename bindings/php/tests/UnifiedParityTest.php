<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use PHPUnit\Framework\TestCase;
use Openxcvr\Unified\{CanonicalJson, Xcvr, XcvrError};
use Openxcvr\Unified\Generated\Value;

/**
 * Unified golden parity against the Rust core's canonical-JSON corpus under
 * tests/golden/unified (written by tools/regen-unified-goldens.sh, never
 * edited). Each case opens the same capture through this wrapper and compares
 * the canonical serialization of the typed identity - or of the typed open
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

    /** @return list<string> corpus-relative golden names, e.g. "cmis/<stem>.identity.json" */
    private static function cases(): array
    {
        $cases = [];
        foreach (self::FAMILIES as $family) {
            foreach (glob(self::root() . '/tests/golden/unified/' . $family . '/*.json') ?: [] as $path) {
                $cases[] = $family . '/' . basename($path);
            }
        }
        sort($cases);
        self::assertNotEmpty($cases, 'No unified goldens; run tools/regen-unified-goldens.sh.');
        return $cases;
    }

    private static function revisionByte(string $family, string $stem): int
    {
        $suffix = $family === 'sff-8472' ? '.a0h.bin' : '.lower.bin';
        $offset = $family === 'sff-8472' ? 94 : 1;
        $data = file_get_contents(self::root() . '/tests/fixtures/' . $family . '/' . $stem . $suffix);
        if ($data === false || strlen($data) <= $offset) { throw new RuntimeException('fixture too short'); }
        return ord($data[$offset]);
    }

    private static function open(string $family, string $stem): Xcvr
    {
        // 0x00 is a defined "unspecified compliance" code in both SFF
        // families: decoding it needs the explicit opt-in, never a silent one.
        $assume = $family !== 'cmis' && self::revisionByte($family, $stem) === 0;
        return Xcvr::openPath(self::root() . '/tests/fixtures/' . $family . '/' . $stem, $assume);
    }

    /** @return iterable<string, array{string}> */
    public static function corpus(): iterable
    {
        foreach (self::cases() as $case) { yield $case => [$case]; }
    }

    /** @dataProvider corpus */
    public function testGoldenParity(string $case): void
    {
        [$family, $file] = explode('/', $case, 2);
        $golden = file_get_contents(self::root() . '/tests/golden/unified/' . $case);
        if (str_ends_with($file, '.open-error.json')) {
            $stem = substr($file, 0, -strlen('.open-error.json'));
            try {
                self::open($family, $stem);
                self::fail('Expected a refused open.');
            } catch (XcvrError $e) {
                self::assertSame('unknown_revision', $e->kind);
                $typed = ['kind' => $e->kind, 'message' => $e->getMessage()];
                if ($e->subject !== null) { $typed['subject'] = $e->subject; }
            }
        } else {
            $h = self::open($family, substr($file, 0, -strlen('.identity.json')));
            try { $typed = $h->identity()->toJson(); } finally { $h->close(); }
        }
        self::assertSame($golden, CanonicalJson::encode($typed));
    }

    public function testCorpusCoversEveryCapture(): void
    {
        $goldens = [];
        foreach (self::cases() as $case) {
            $stem = str_replace(['.identity.json', '.open-error.json'], '', $case);
            $goldens[$stem] = true;
        }
        foreach (self::FAMILIES as $family) {
            foreach (['*.lower.bin', '*.a0h.bin'] as $pattern) {
                foreach (glob(self::root() . '/tests/fixtures/' . $family . '/' . $pattern) ?: [] as $path) {
                    $stem = $family . '/' . preg_replace('/\.(lower|a0h)\.bin$/D', '', basename($path));
                    self::assertArrayHasKey($stem, $goldens, $stem . ' has no unified golden');
                }
            }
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
