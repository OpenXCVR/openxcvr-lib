<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use Openxcvr\Unified\{CanonicalJson, Xcvr};
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

final class UnifiedSteppersTest extends TestCase
{
    public static function scenarios(): iterable
    {
        foreach (['firmware' => 'mailbox_busy', 'application' => 'configuration_failed', 'diagnostics' => 'wait_out_of_bounds'] as $procedure => $failure) {
            foreach ([false, true] as $fail) {
                yield $procedure . ($fail ? '/failure' : '/success') => [$procedure, $fail ? 'failure' : 'success', $fail ? $failure : null];
            }
        }
        yield 'diagnostics/transport' => ['diagnostics', 'transport', 'action_failed'];
    }

    #[DataProvider('scenarios')]
    public function testCallerDrivenStepper(string $procedure, string $suffix, ?string $failure): void
    {
        $fail = $suffix === 'failure';
        $root = dirname(__DIR__, 3);
        $pages = str_repeat("\0", 256 * 256);
        $reactions = [];
        $store = static function (int $at, string $data) use (&$pages): void {
            $pages = substr_replace($pages, $data, $at, strlen($data));
        };
        foreach (file("$root/tests/fixtures/unified-steppers/$procedure.script", FILE_IGNORE_NEW_LINES) as $line) {
            [$op, $page, $offset, $hex] = explode(' ', $line);
            $at = 256 * (int)$page + (int)$offset;
            $bytes = hex2bin($hex);
            if ($op === 'on') {
                $reactions[] = ['at' => $at, 'data' => $bytes, 'sets' => []];
            } else {
                self::assertSame('set', $op);
                if ($reactions === []) { $store($at, $bytes); }
                else { $reactions[array_key_last($reactions)]['sets'][] = [$at, $bytes]; }
            }
        }
        $h = Xcvr::openBytes(substr($pages, 0, 256));
        try {
            $step = match ($procedure) {
                'firmware' => $h->planFirmwareUpdate(hex2bin('000102030405060708090a0b0c0d0e0f')),
                'application' => $h->planSelectApplication(1, [2, 3]),
                'diagnostics' => $h->planDiagnostics([1]),
            };
        } finally { $h->close(); }
        if ($fail && $procedure === 'firmware') { $pages[37] = "\x81"; }
        $actions = [];
        try {
            for ($i = 0; $i < 200; $i++) {
                $a = $step->nextAction();
                $actions[] = $a;
                if ($a['kind'] === 'finished' || $a['kind'] === 'failure') {
                    self::assertSame($failure !== null ? 'failure' : 'finished', $a['kind']);
                    if ($failure !== null) { self::assertSame($failure, $a['reason']['kind']); }
                    else { self::assertSame([], $reactions); }
                    self::assertSame(file_get_contents("$root/tests/golden/unified/cmis/stepper.$procedure.$suffix.json"), CanonicalJson::encode($actions));
                    return;
                }
                if ($a['kind'] === 'wait') {
                    if ($procedure === 'firmware' && $a['min_ns'] === 6000000000) { $pages[37] = "\0"; }
                    $step->reportWait($a['min_ns'] - (int)($fail && $procedure === 'diagnostics'));
                    continue;
                }
                $r = $a['range'];
                self::assertSame([0x50, 0], [$r['slave_addr'], $r['bank']]);
                $at = 256 * $r['page'] + $r['offset'];
                if ($a['kind'] === 'read') { $step->reportRead(substr($pages, $at, $r['len']), 0); continue; }
                self::assertSame('write', $a['kind']);
                $data = hex2bin($a['bytes']);
                self::assertSame($r['len'], strlen($data));
                if ($suffix === 'transport') { $step->reportFailure("scripted \0I/O fault", 0); continue; }
                $store($at, $data);
                if ($reactions !== [] && $reactions[0]['at'] === $at && $reactions[0]['data'] === $data) {
                    foreach (array_shift($reactions)['sets'] as [$target, $value]) { $store($target, $value); }
                }
                if ($fail && $procedure === 'application' && $at === 16 * 256 + 143) { $pages[17 * 256 + 202] = "\x20"; }
                $step->reportWrite(0);
            }
            self::fail('Stepper did not terminate');
        } finally { $step->close(); }
    }
}
