<?php
declare(strict_types=1);

/**
 * PHP legacy binding contract (C5a). Standalone PSR-4 script: no Composer.
 * Run: php bindings/php/tests/legacy_contract.php
 * Exits non-zero on the first failed assertion.
 */

spl_autoload_register(static function (string $class): void {
    $prefix = 'Openxcvr\\';
    if (!str_starts_with($class, $prefix)) {
        return;
    }
    $relative = substr($class, strlen($prefix));
    $path = __DIR__ . '/../src/' . str_replace('\\', '/', $relative) . '.php';
    if (is_file($path)) {
        require $path;
    }
});

function legacy_contract_fail(string $message): void
{
    fwrite(STDERR, "legacy_contract: {$message}\n");
    exit(1);
}

function legacy_contract_expect(bool $ok, string $message): void
{
    if (!$ok) {
        legacy_contract_fail($message);
    }
}

function legacy_contract_zeros(int $len): string
{
    return str_repeat("\x00", $len);
}

function legacy_contract_cmis_lower(int $revByte, bool $flat): string
{
    $lower = legacy_contract_zeros(128);
    $lower[1] = chr($revByte);
    if ($flat) {
        $lower[2] = "\x80";
    }
    return $lower;
}

/**
 * @param callable():mixed $fn
 */
function legacy_contract_expect_invalid(callable $fn, string $message, string $label): void
{
    try {
        $fn();
    } catch (\InvalidArgumentException $e) {
        legacy_contract_expect(
            $e->getMessage() === $message,
            "{$label} message: got {$e->getMessage()}"
        );
        return;
    } catch (\Throwable $e) {
        legacy_contract_fail($label . ' threw ' . $e::class . ': ' . $e->getMessage());
    }
    legacy_contract_fail("{$label} did not throw");
}

foreach ([0xAA, 0xFE] as $revByte) {
    $hex = sprintf('0x%02X', $revByte);
    $result = Openxcvr\OpenxcvrDecoder::decodeCmis(
        legacy_contract_cmis_lower($revByte, false),
        legacy_contract_zeros(128)
    );
    legacy_contract_expect($result['decode_status'] === 'rejected', "$hex decode_status");
    legacy_contract_expect(
        $result['rejection']['reason'] === "unknown_major_revision: {$hex}",
        "$hex reason: got {$result['rejection']['reason']}"
    );
    $detail = "Lower memory byte 1 = {$hex}; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1).";
    legacy_contract_expect(
        $result['rejection']['detail'] === $detail,
        "$hex detail: got {$result['rejection']['detail']}"
    );
}

foreach ([0x30, 0x40, 0x53] as $revByte) {
    $result = Openxcvr\OpenxcvrDecoder::decodeCmis(
        legacy_contract_cmis_lower($revByte, false),
        legacy_contract_zeros(128)
    );
    $label = sprintf('0x%02X', $revByte);
    legacy_contract_expect($result['decode_status'] === 'ok', "$label admitted decode_status");
    legacy_contract_expect(!isset($result['rejection']), "$label admitted still rejected");
    $revision = sprintf('%d.%d', $revByte >> 4, $revByte & 0xF);
    legacy_contract_expect(
        $result['module']['cmis_revision'] === $revision,
        "$label cmis_revision: got {$result['module']['cmis_revision']}"
    );
}

foreach ([false, true] as $flat) {
    $lower = legacy_contract_cmis_lower(0x53, $flat);
    $page00 = legacy_contract_zeros(128);
    $omitted = Openxcvr\OpenxcvrDecoder::decodeCmis($lower, $page00);
    $explicit = Openxcvr\OpenxcvrDecoder::decodeCmis($lower, $page00, '', '');
    $label = $flat ? 'flat' : 'paged';
    legacy_contract_expect($omitted === $explicit, "$label empty optional pages differ from omitted");
    legacy_contract_expect($explicit['decode_status'] === 'ok', "$label empty decode_status");
    legacy_contract_expect($explicit['lanes'] === null, "$label empty lanes");
    legacy_contract_expect($explicit['flags'] === null, "$label empty flags");
}

$page00 = legacy_contract_zeros(128);
$page128 = legacy_contract_zeros(128);
$flat128 = Openxcvr\OpenxcvrDecoder::decodeCmis(
    legacy_contract_cmis_lower(0x53, true),
    $page00,
    $page128,
    ''
);
legacy_contract_expect($flat128['decode_status'] === 'ok', 'flat page 01h 128 decode_status');
legacy_contract_expect($flat128['lanes'] === null, 'flat page 01h 128 lanes');
$flat11 = Openxcvr\OpenxcvrDecoder::decodeCmis(
    legacy_contract_cmis_lower(0x53, true),
    $page00,
    '',
    $page128
);
legacy_contract_expect($flat11['decode_status'] === 'ok', 'flat page 11h 128 decode_status');
legacy_contract_expect($flat11['lanes'] === null, 'flat page 11h 128 lanes');
$paged128 = Openxcvr\OpenxcvrDecoder::decodeCmis(
    legacy_contract_cmis_lower(0x53, false),
    $page00,
    $page128,
    $page128
);
legacy_contract_expect($paged128['decode_status'] === 'ok', 'paged pages 128 decode_status');
legacy_contract_expect(
    is_array($paged128['lanes']) && count($paged128['lanes']) === 8,
    'paged pages 128 lanes'
);

foreach (['01h', '11h'] as $which) {
    foreach ([1, 127] as $len) {
        foreach ([true, false] as $flat) {
            foreach ([0, 128] as $otherLen) {
                $short = legacy_contract_zeros($len);
                $other = $otherLen === 0 ? '' : legacy_contract_zeros($otherLen);
                $page01 = $which === '01h' ? $short : $other;
                $page11 = $which === '11h' ? $short : $other;
                $flatLabel = $flat ? 'flat' : 'paged';
                legacy_contract_expect_invalid(
                    static function () use ($flat, $page01, $page11): void {
                        Openxcvr\OpenxcvrDecoder::decodeCmis(
                            legacy_contract_cmis_lower(0x53, $flat),
                            legacy_contract_zeros(128),
                            $page01,
                            $page11
                        );
                    },
                    "page {$which} too short: {$len} bytes",
                    "page {$which} {$len} {$flatLabel} other {$otherLen}"
                );
            }
        }
    }
}

legacy_contract_expect_invalid(
    static function (): void {
        Openxcvr\OpenxcvrDecoder::decodeCmis(
            legacy_contract_cmis_lower(0xAA, true),
            legacy_contract_zeros(128),
            legacy_contract_zeros(1),
            ''
        );
    },
    'page 01h too short: 1 bytes',
    'unknown major short page 01h'
);

legacy_contract_expect_invalid(
    static function (): void {
        Openxcvr\OpenxcvrDecoder::decodeCmis(
            legacy_contract_zeros(2),
            legacy_contract_zeros(128),
            legacy_contract_zeros(1),
            legacy_contract_zeros(1)
        );
    },
    'lower page too short: 2 bytes',
    'short lower before short optional pages'
);

foreach (['a0h', 'a2h'] as $which) {
    foreach ([0, 1, 127] as $len) {
        $short = legacy_contract_zeros($len);
        $full = legacy_contract_zeros(256);
        $a0 = $which === 'a0h' ? $short : $full;
        $a2 = $which === 'a2h' ? $short : $full;
        legacy_contract_expect_invalid(
            static function () use ($a0, $a2): void {
                Openxcvr\OpenxcvrDecoder::decodeSff8472($a0, $a2);
            },
            "{$which} too short: {$len} bytes",
            "{$which} {$len}"
        );
    }
}

legacy_contract_expect_invalid(
    static function (): void {
        Openxcvr\OpenxcvrDecoder::decodeSff8472('', '');
    },
    'a0h too short: 0 bytes',
    'both sff inputs empty'
);

foreach (['a0h', 'a2h'] as $which) {
    foreach ([128, 255, 256] as $len) {
        $prefix = legacy_contract_zeros($len);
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
        $other = legacy_contract_zeros(256);
        if ($which === 'a0h') {
            $got = Openxcvr\OpenxcvrDecoder::decodeSff8472($prefix, $other);
            $want = Openxcvr\OpenxcvrDecoder::decodeSff8472($explicit, $other);
            legacy_contract_expect(
                $got['identity']['vendor_name'] === 'PADTEST' . str_repeat("\x00", 9),
                "{$which} {$len} vendor_name"
            );
        } else {
            $got = Openxcvr\OpenxcvrDecoder::decodeSff8472($other, $prefix);
            $want = Openxcvr\OpenxcvrDecoder::decodeSff8472($other, $explicit);
            legacy_contract_expect(
                $got['checksums']['cc_dmi']['computed'] === '0x0A',
                "{$which} {$len} cc_dmi"
            );
        }
        legacy_contract_expect($got === $want, "{$which} {$len} pad mismatch");
        legacy_contract_expect($got['decode_status'] === 'ok', "{$which} {$len} decode_status");
    }
}

foreach (['a0h', 'a2h'] as $which) {
    $base = legacy_contract_zeros(256);
    if ($which === 'a0h') {
        $base = substr_replace($base, 'PADTEST', 20, 7);
    } else {
        $base[10] = "\x0A";
    }
    $over = $base . str_repeat("\xFF", 44);
    $other = legacy_contract_zeros(256);
    if ($which === 'a0h') {
        $got = Openxcvr\OpenxcvrDecoder::decodeSff8472($over, $other);
        $want = Openxcvr\OpenxcvrDecoder::decodeSff8472($base, $other);
    } else {
        $got = Openxcvr\OpenxcvrDecoder::decodeSff8472($other, $over);
        $want = Openxcvr\OpenxcvrDecoder::decodeSff8472($other, $base);
    }
    legacy_contract_expect($got === $want, "{$which} 300-byte handling");
    legacy_contract_expect($got['decode_status'] === 'ok', "{$which} 300 decode_status");
}

echo "legacy contract ok\n";
