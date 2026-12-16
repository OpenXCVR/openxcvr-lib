<?php
declare(strict_types=1);

use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;
use Openxcvr\OpenxcvrDecoder;

class ParityTest extends TestCase
{
    public static function goldenProvider(): array
    {
        $repoRoot  = __DIR__ . '/../../..';
        $cases = [];

        foreach (['cmis', 'sff-8636', 'sff-8472'] as $spec) {
            $goldenDir = "$repoRoot/tests/golden/$spec";
            $fixtureDir = "$repoRoot/tests/fixtures/$spec";
            foreach (glob("$goldenDir/*.json") ?: [] as $path) {
                $stem = basename($path, '.json');
                if (str_starts_with($stem, '_')) {
                    continue;
                }
                $required = match ($spec) {
                    'cmis' => "$fixtureDir/$stem.lower.bin",
                    'sff-8636' => "$fixtureDir/$stem.lower.bin",
                    'sff-8472' => "$fixtureDir/$stem.a0h.bin",
                };
                if (!is_file($required)) {
                    throw new \RuntimeException("Golden $spec/$stem has no required capture: $required");
                }
                $cases["$spec/$stem"] = [$spec, $stem];
            }
        }

        if (count($cases) === 0) {
            throw new \RuntimeException("No parity fixtures found — check golden/fixture paths");
        }

        return $cases;
    }

    public function testSff8636InterruptSummaryUsesBooleanFlags(): void
    {
        $fixtureDir = __DIR__ . '/../../../tests/fixtures/sff-8636';
        $stem = 'finisar-ftl410qe3c-40g-sr4';
        $base = (string) file_get_contents("$fixtureDir/$stem.lower.bin");
        $page00h = (string) file_get_contents("$fixtureDir/$stem.page-00h.bin");
        self::assertSame(0x00, ord($base[1])); // Capture reports revision unspecified.

        // Preserve the facade's existing summary: reported IntL or a lane
        // LOS/power/bias flag. Cleared generated booleans are not integer zero.
        $flagBytes = [3, 9, 10, 11, 12, 13, 14];
        foreach ($flagBytes as $offset) {
            $base[$offset] = "\x00";
        }
        foreach ([false, true] as $deasserted) {
            $lower = $base;
            $lower[2] = chr((ord($base[2]) & ~0x02) | ($deasserted ? 0x02 : 0));
            $result = OpenxcvrDecoder::decodeSff8636($lower, $page00h);
            self::assertSame(!$deasserted, $result['flags']['interrupt_asserted']);
        }
        $base[2] = chr(ord($base[2]) | 0x02);
        foreach ($flagBytes as $offset) {
            foreach (range(0, 7) as $bit) {
                $lower = $base;
                $lower[$offset] = chr(1 << $bit);
                $result = OpenxcvrDecoder::decodeSff8636($lower, $page00h);
                self::assertTrue($result['flags']['interrupt_asserted'], "flag $offset.$bit");
            }
        }
    }

    public function testSff8472LaneStatusBitsAreIndependent(): void
    {
        $fixtureDir = __DIR__ . '/../../../tests/fixtures/sff-8472';
        $stem = 'finisar-ftlx8571d3bcl-mup0wb0';
        $a0h = (string) file_get_contents("$fixtureDir/$stem.a0h.bin");
        $base = (string) file_get_contents("$fixtureDir/$stem.a2h.bin");
        self::assertSame(0x03, ord($a0h[94])); // Capture reports SFF-8472 Rev 10.2.

        foreach (range(0, 7) as $bit) {
            $a2h = $base;
            $a2h[110] = chr(1 << $bit);
            $lane = OpenxcvrDecoder::decodeSff8472($a0h, $a2h)['lanes'][0];
            self::assertSame($bit === 1, $lane['rx_los'], "status bit $bit: rx_los");
            self::assertSame($bit === 2, $lane['tx_fault'], "status bit $bit: tx_fault");
            self::assertSame($bit === 7, $lane['tx_disable'], "status bit $bit: tx_disable");
        }
    }

    public function testCmisLaneStatusLatches(): void
    {
        // Pin the per-lane status latches (rx_los ← LOSFlagRx, Table 8-88;
        // tx_fault ← FailureFlagTx, Table 8-87) on the one fixture whose
        // Page 11h carries real latched values, independently of the deep
        // golden compare: fboss-cmis-4-0-qsfp112-200g-fr4 has rx_los latched
        // on lanes 1/3 and tx_fault on lanes 2/4, everything else clear.
        $repoRoot   = __DIR__ . '/../../..';
        $fixtureDir = "$repoRoot/tests/fixtures/cmis";
        $stem = 'fboss-cmis-4-0-qsfp112-200g-fr4';
        $result = OpenxcvrDecoder::decodeCmis(
            (string) file_get_contents("$fixtureDir/$stem.lower.bin"),
            (string) file_get_contents("$fixtureDir/$stem.page-00h.bin"),
            (string) file_get_contents("$fixtureDir/$stem.page-01h.bin"),
            (string) file_get_contents("$fixtureDir/$stem.page-11h.bin"),
            self::loadVdmPages($fixtureDir, $stem),
        );
        $lanes = $result['lanes'];
        self::assertIsArray($lanes);
        self::assertCount(8, $lanes);
        foreach ($lanes as $i => $lane) {
            $idx = $i + 1;
            self::assertSame($idx === 1 || $idx === 3, $lane['rx_los'], "lane $idx rx_los");
            self::assertSame($idx === 2 || $idx === 4, $lane['tx_fault'], "lane $idx tx_fault");
        }
    }

    /** @return array<string, array{0: int}> */
    public static function legacyCmisUnknownMajorProvider(): array
    {
        return [
            '0xAA' => [0xAA],
            '0xFE' => [0xFE],
        ];
    }

    #[DataProvider('legacyCmisUnknownMajorProvider')]
    public function testLegacyCmisUnknownMajorDetail(int $revByte): void
    {
        $result = OpenxcvrDecoder::decodeCmis(
            self::legacyCmisLower($revByte, false),
            self::legacyZeros(128),
        );
        $hex = sprintf('0x%02X', $revByte);
        self::assertSame('rejected', $result['decode_status']);
        self::assertSame("unknown_major_revision: {$hex}", $result['rejection']['reason']);
        self::assertSame(
            "Lower memory byte 1 = {$hex}; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1).",
            $result['rejection']['detail']
        );
    }

    /** @return array<string, array{0: int}> */
    public static function legacyCmisAdmittedRevisionProvider(): array
    {
        return [
            '3.0' => [0x30],
            '4.0' => [0x40],
            '5.3' => [0x53],
        ];
    }

    #[DataProvider('legacyCmisAdmittedRevisionProvider')]
    public function testLegacyCmisAdmittedRevisionIsNotRejected(int $revByte): void
    {
        $result = OpenxcvrDecoder::decodeCmis(
            self::legacyCmisLower($revByte, false),
            self::legacyZeros(128),
        );
        self::assertSame('ok', $result['decode_status']);
        self::assertArrayNotHasKey('rejection', $result);
        self::assertSame(
            sprintf('%d.%d', $revByte >> 4, $revByte & 0xF),
            $result['module']['cmis_revision']
        );
    }

    public function testLegacyCmisEmptyOptionalPagesStayAbsent(): void
    {
        foreach ([false, true] as $flat) {
            $lower = self::legacyCmisLower(0x53, $flat);
            $page00 = self::legacyZeros(128);
            $omitted = OpenxcvrDecoder::decodeCmis($lower, $page00);
            $explicit = OpenxcvrDecoder::decodeCmis($lower, $page00, '', '');
            self::assertSame($omitted, $explicit);
            self::assertSame('ok', $explicit['decode_status']);
            self::assertNull($explicit['lanes']);
            self::assertNull($explicit['flags']);
        }
    }

    public function testLegacyCmisOptionalPageOf128IsAccepted(): void
    {
        $page00 = self::legacyZeros(128);
        $page = self::legacyZeros(128);

        $flat01 = OpenxcvrDecoder::decodeCmis(
            self::legacyCmisLower(0x53, true),
            $page00,
            $page,
            ''
        );
        self::assertSame('ok', $flat01['decode_status']);
        self::assertNull($flat01['lanes']);

        $flat11 = OpenxcvrDecoder::decodeCmis(
            self::legacyCmisLower(0x53, true),
            $page00,
            '',
            $page
        );
        self::assertSame('ok', $flat11['decode_status']);
        self::assertNull($flat11['lanes']);

        $paged = OpenxcvrDecoder::decodeCmis(
            self::legacyCmisLower(0x53, false),
            $page00,
            $page,
            $page
        );
        self::assertSame('ok', $paged['decode_status']);
        self::assertCount(8, $paged['lanes']);
    }

    /**
     * @return array<string, array{0: string, 1: int, 2: bool, 3: int}>
     */
    public static function legacyCmisShortOptionalPageProvider(): array
    {
        $cases = [];
        foreach (['01h', '11h'] as $which) {
            foreach ([1, 127] as $len) {
                foreach ([true, false] as $flat) {
                    foreach ([0, 128] as $other) {
                        $flatLabel = $flat ? 'flat' : 'paged';
                        $cases["{$which} {$len} {$flatLabel} other {$other}"] = [$which, $len, $flat, $other];
                    }
                }
            }
        }
        return $cases;
    }

    #[DataProvider('legacyCmisShortOptionalPageProvider')]
    public function testLegacyCmisShortOptionalPageThrows(
        string $which,
        int $len,
        bool $flat,
        int $otherLen
    ): void {
        $short = self::legacyZeros($len);
        $other = $otherLen === 0 ? '' : self::legacyZeros($otherLen);
        $page01 = $which === '01h' ? $short : $other;
        $page11 = $which === '11h' ? $short : $other;
        try {
            OpenxcvrDecoder::decodeCmis(
                self::legacyCmisLower(0x53, $flat),
                self::legacyZeros(128),
                $page01,
                $page11
            );
            self::fail("page {$which} length {$len} was accepted");
        } catch (\InvalidArgumentException $e) {
            self::assertSame("page {$which} too short: {$len} bytes", $e->getMessage());
        }
    }

    public function testLegacyCmisShortOptionalPagePrecedesRejectionDocument(): void
    {
        try {
            OpenxcvrDecoder::decodeCmis(
                self::legacyCmisLower(0xAA, true),
                self::legacyZeros(128),
                self::legacyZeros(1),
                ''
            );
            self::fail('short page produced a document');
        } catch (\InvalidArgumentException $e) {
            self::assertSame('page 01h too short: 1 bytes', $e->getMessage());
        }
    }

    public function testLegacyCmisLowerLengthPrecedesOptionalPageCheck(): void
    {
        try {
            OpenxcvrDecoder::decodeCmis(
                self::legacyZeros(2),
                self::legacyZeros(128),
                self::legacyZeros(1),
                self::legacyZeros(1)
            );
            self::fail('short lower was accepted');
        } catch (\InvalidArgumentException $e) {
            self::assertSame('lower page too short: 2 bytes', $e->getMessage());
        }
    }

    /** @return array<string, array{0: string, 1: int}> */
    public static function legacySff8472ShortProvider(): array
    {
        $cases = [];
        foreach (['a0h', 'a2h'] as $which) {
            foreach ([0, 1, 127] as $len) {
                $cases["{$which} {$len}"] = [$which, $len];
            }
        }
        return $cases;
    }

    #[DataProvider('legacySff8472ShortProvider')]
    public function testLegacySff8472ShortInputThrows(string $which, int $len): void
    {
        $short = self::legacyZeros($len);
        $full = self::legacyZeros(256);
        $a0 = $which === 'a0h' ? $short : $full;
        $a2 = $which === 'a2h' ? $short : $full;
        try {
            OpenxcvrDecoder::decodeSff8472($a0, $a2);
            self::fail("{$which} length {$len} was accepted");
        } catch (\InvalidArgumentException $e) {
            self::assertSame("{$which} too short: {$len} bytes", $e->getMessage());
        }
    }

    public function testLegacySff8472EmptyPairReportsA0h(): void
    {
        try {
            OpenxcvrDecoder::decodeSff8472('', '');
            self::fail('empty SFF-8472 inputs were accepted');
        } catch (\InvalidArgumentException $e) {
            self::assertSame('a0h too short: 0 bytes', $e->getMessage());
        }
    }

    /** @return array<string, array{0: string, 1: int}> */
    public static function legacySff8472PadProvider(): array
    {
        $cases = [];
        foreach (['a0h', 'a2h'] as $which) {
            foreach ([128, 255, 256] as $len) {
                $cases["{$which} {$len}"] = [$which, $len];
            }
        }
        return $cases;
    }

    #[DataProvider('legacySff8472PadProvider')]
    public function testLegacySff8472MatchesExplicitZeroPad(string $which, int $len): void
    {
        $prefix = self::legacyZeros($len);
        if ($which === 'a0h') {
            $prefix = substr_replace($prefix, 'PADTEST', 20, 7);
            if ($len >= 255) {
                $prefix[254] = "\x5A";
            }
        } else {
            $prefix[10] = "\x0A";
            if ($len >= 255) {
                $prefix[254] = "\x5A";
            }
        }
        $explicit = $prefix . str_repeat("\x00", 256 - strlen($prefix));
        $other = self::legacyZeros(256);
        if ($which === 'a0h') {
            $got = OpenxcvrDecoder::decodeSff8472($prefix, $other);
            $want = OpenxcvrDecoder::decodeSff8472($explicit, $other);
            self::assertSame('PADTEST' . str_repeat("\x00", 9), $got['identity']['vendor_name']);
        } else {
            $got = OpenxcvrDecoder::decodeSff8472($other, $prefix);
            $want = OpenxcvrDecoder::decodeSff8472($other, $explicit);
            self::assertSame('0x0A', $got['checksums']['cc_dmi']['computed']);
        }
        self::assertSame($want, $got);
        self::assertSame('ok', $got['decode_status']);
    }

    public function testLegacySff8472OversizedInputsKeepExistingHandling(): void
    {
        foreach (['a0h', 'a2h'] as $which) {
            $base = self::legacyZeros(256);
            if ($which === 'a0h') {
                $base = substr_replace($base, 'PADTEST', 20, 7);
            } else {
                $base[10] = "\x0A";
            }
            $over = $base . str_repeat("\xFF", 44);
            $other = self::legacyZeros(256);
            if ($which === 'a0h') {
                self::assertSame(
                    OpenxcvrDecoder::decodeSff8472($base, $other),
                    OpenxcvrDecoder::decodeSff8472($over, $other)
                );
            } else {
                self::assertSame(
                    OpenxcvrDecoder::decodeSff8472($other, $base),
                    OpenxcvrDecoder::decodeSff8472($other, $over)
                );
            }
        }
    }

    #[DataProvider('goldenProvider')]
    public function testParity(string $spec, string $stem): void
    {
        $repoRoot   = __DIR__ . '/../../..';
        $fixtureDir = "$repoRoot/tests/fixtures/$spec";
        $goldenDir  = "$repoRoot/tests/golden/$spec";

        $golden = json_decode(
            (string) file_get_contents("$goldenDir/$stem.json"),
            true,
            512,
            JSON_THROW_ON_ERROR
        );

        $result = match ($spec) {
            'cmis' => OpenxcvrDecoder::decodeCmis(
                (string) file_get_contents("$fixtureDir/$stem.lower.bin"),
                file_exists("$fixtureDir/$stem.page-00h.bin")
                    ? (string) file_get_contents("$fixtureDir/$stem.page-00h.bin")
                    : str_repeat("\x00", 128),
                file_exists("$fixtureDir/$stem.page-01h.bin")
                    ? (string) file_get_contents("$fixtureDir/$stem.page-01h.bin")
                    : '',
                file_exists("$fixtureDir/$stem.page-11h.bin")
                    ? (string) file_get_contents("$fixtureDir/$stem.page-11h.bin")
                    : '',
                self::loadVdmPages($fixtureDir, $stem),
            ),
            'sff-8636' => OpenxcvrDecoder::decodeSff8636(
                (string) file_get_contents("$fixtureDir/$stem.lower.bin"),
                (string) file_get_contents("$fixtureDir/$stem.page-00h.bin"),
            ),
            'sff-8472' => OpenxcvrDecoder::decodeSff8472(
                (string) file_get_contents("$fixtureDir/$stem.a0h.bin"),
                (string) file_get_contents("$fixtureDir/$stem.a2h.bin"),
            ),
            default => throw new \RuntimeException("Unknown spec $spec"),
        };
        $resultNorm = json_decode((string) json_encode($result), true, 512, JSON_THROW_ON_ERROR);

        $skipKeys = $spec === 'cmis' ? ['_metadata', 'module_type'] : ['_metadata'];
        $diffs    = $this->diffRecursive($golden, $resultNorm, '', $skipKeys);

        $this->assertEmpty(
            $diffs,
            "Parity failure for $stem:\n" . implode("\n", $diffs)
        );
    }

    /**
     * Load a fixture's VDM page slices (CMIS § 8.27), keyed by page tag
     * '20h'..'2fh' for decodeCmis. 2Eh is not part of the VDM feature and has
     * no slice; the complete set gates the `vdm` block.
     *
     * @return array<string, string>
     */
    private static function loadVdmPages(string $fixtureDir, string $stem): array
    {
        $pages = [];
        foreach (
            ['20h', '21h', '22h', '23h', '24h', '25h', '26h', '27h',
             '28h', '29h', '2ah', '2bh', '2ch', '2dh', '2fh'] as $tag
        ) {
            $path = "$fixtureDir/$stem.page-$tag.bin";
            if (file_exists($path)) {
                $pages[$tag] = (string) file_get_contents($path);
            }
        }
        return $pages;
    }

    /**
     * @param array<string, mixed>|mixed $golden
     * @param array<string, mixed>|mixed $result
     * @param list<string> $skipKeys
     * @return list<string>
     */
    private function diffRecursive(mixed $golden, mixed $result, string $path, array $skipKeys): array
    {
        $diffs = [];

        if (is_array($golden) && array_is_list($golden)) {
            if (!is_array($result)) {
                return ["$path: type mismatch (golden=list, result=" . gettype($result) . ')'];
            }
            if (count($golden) !== count($result)) {
                $diffs[] = "$path: list length " . count($result) . ' != ' . count($golden);
            }
            foreach ($golden as $i => $gv) {
                if (isset($result[$i])) {
                    $diffs = [...$diffs, ...$this->diffRecursive($gv, $result[$i], "{$path}[$i]", $skipKeys)];
                }
            }
        } elseif (is_array($golden)) {
            if (!is_array($result)) {
                return ["$path: type mismatch (golden=map, result=" . gettype($result) . ')'];
            }
            $allKeys = array_unique([...array_keys($golden), ...array_keys($result)]);
            sort($allKeys);
            foreach ($allKeys as $k) {
                if (in_array($k, $skipKeys, true)) {
                    continue;
                }
                $child = $path !== '' ? "$path.$k" : $k;
                if (!array_key_exists($k, $result)) {
                    $diffs[] = "$child: missing from result (golden=" . json_encode($golden[$k]) . ')';
                } elseif (!array_key_exists($k, $golden)) {
                    $diffs[] = "$child: extra in result (result=" . json_encode($result[$k]) . ')';
                } else {
                    $diffs = [...$diffs, ...$this->diffRecursive($golden[$k], $result[$k], $child, $skipKeys)];
                }
            }
        } else {
            if (json_encode($golden) !== json_encode($result)) {
                $diffs[] = "$path: " . json_encode($result) . ' != ' . json_encode($golden);
            }
        }

        return $diffs;
    }

    private static function legacyZeros(int $len): string
    {
        return str_repeat("\x00", $len);
    }

    private static function legacyCmisLower(int $revByte, bool $flat): string
    {
        $lower = self::legacyZeros(128);
        $lower[1] = chr($revByte);
        if ($flat) {
            $lower[2] = "\x80";
        }
        return $lower;
    }
}
