<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use Openxcvr\Unified\{CanonicalJson, Transport, Xcvr, XcvrError};
use PHPUnit\Framework\TestCase;

final class UnifiedControlsTest extends TestCase
{
    public function testControlGoldens(): void
    {
        foreach ([
            'cmis' => [['80/0/0' => [0 => 0x18, 1 => 0x53, 3 => 6, 26 => 0x70], '80/1/0' => [142 => 1, 155 => 2],
                '80/16/0' => [130 => 5], '80/16/1' => [130 => 8]], [["\xff", "\xff"], ["\x60"], ["\x40", "\x06"]]],
            'sff-8636' => [['80/0/0' => [0 => 0x11, 1 => 0x0a, 86 => 0xa5, 93 => 3, 195 => 0x10, 221 => 1]],
                [["\xa7"], ["\x01"], ["\x00"]]],
            'sff-8472' => [['80/0/0' => [0 => 3], '160/0/0' => [92 => 0x40, 93 => 0x40, 94 => 0x0a], '162/0/0' => [110 => 0x98]],
                [["\xd8"], null, null]],
        ] as $family => [$windows, $readbacks]) {
            $module = new class($windows) implements Transport {
                public int $writes = 0;
                public function __construct(private array $windows) {}
                public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string
                {
                    $window = $this->windows["$slaveAddr/$page/$bank"] ?? throw new \LogicException('Unexpected read');
                    $out = '';
                    for ($i = 0; $i < $length; ++$i) { $out .= chr($window[$offset + $i] ?? 0); }
                    return $out;
                }
                public function write(int $slaveAddr, int $page, int $bank, int $offset, string $bytes): void
                {
                    ++$this->writes;
                    throw new \LogicException('Planning must not write');
                }
            };
            $handle = Xcvr::openTransport($module);
            try {
                foreach ([
                    'tx_disable' => fn() => $handle->planTxDisable($family === 'sff-8636' ? 2 : null, true),
                    'low_power' => fn() => $handle->planLowPower(false),
                    'reset' => fn() => $handle->planReset(),
                ] as $name => $call) {
                    $correct = array_shift($readbacks);
                    try {
                        $plan = $call();
                        self::assertNotNull($correct);
                        $unchanged = array_map(fn($c) => $module->read($c->slave_addr, $c->page, $c->bank, $c->offset, $c->len), $plan->confirmations);
                        self::assertTrue($plan->check($correct));
                        self::assertFalse($plan->check($unchanged));
                        self::assertFalse($plan->check([]));
                        self::assertFalse($plan->check([...$correct, "\x00"]));
                        $correct[0] .= "\x00";
                        self::assertFalse($plan->check($correct));
                        $value = $plan->toJson();
                    } catch (XcvrError $error) {
                        self::assertNull($correct);
                        self::assertSame('unsupported', $error->kind);
                        $value = ['kind' => $error->kind, 'subject' => $error->subject, 'message' => $error->getMessage()];
                    }
                    $root = dirname(__DIR__, 3);
                    self::assertSame(file_get_contents("$root/tests/golden/unified/$family/control.$name.json"), CanonicalJson::encode($value), "$family/$name");
                }
                if ($family === 'sff-8636') { $satisfied = $handle->planTxDisable(1, true); }
            } finally { $handle->close(); }
            if ($family === 'sff-8636') { self::assertFalse($satisfied->check(["\xa5"])); }
            self::assertSame(0, $module->writes);
        }
    }

    public function testPlanFromSuppliedCaptureBytes(): void
    {
        $lower = str_pad("\x11\x0a", 128, "\x00");
        $lower[93] = "\x03";
        $upper = str_repeat("\x00", 128);
        $upper[221 - 128] = "\x01";
        $h = Xcvr::openBytes(['lower' => $lower, 'page-00h' => $upper]);
        try { $plan = $h->planReset(); }
        finally { $h->close(); }
        $root = dirname(__DIR__, 3);
        self::assertSame(file_get_contents("$root/tests/golden/unified/sff-8636/control.reset.json"), CanonicalJson::encode($plan->toJson()));
        self::assertTrue($plan->check(["\x00"]));
        self::assertFalse($plan->check(["\x03"]));
    }

    public function testNativeControlRejectsNonBooleanOnByte(): void
    {
        $ffi = \Openxcvr\Unified\Native::library();
        $lower = str_pad("\x11\x0a", 128, "\x00");
        $lower[86] = "\xa5";
        $lower[93] = "\x03";
        $upper = str_repeat("\x00", 128);
        $upper[195 - 128] = "\x10";
        $upper[221 - 128] = "\x01";
        [$parts, $keep] = \Openxcvr\Unified\Native::pages($ffi, ['lower' => $lower, 'page-00h' => $upper]);
        $handle = \Openxcvr\Unified\Native::openDirect($ffi, 'pages', [$parts, 2], false, false);
        try {
            $concept = \Openxcvr\Unified\Generated\Types::CONCEPT_CODES['tx_disable_control'];
            foreach ([2, 255] as $badOn) {
                $plan = $ffi->new('openxcvr_unified_control_plan *');
                $error = $ffi->new('openxcvr_unified_error *');
                $status = $ffi->openxcvr_unified_plan_control($handle, $concept, 2, $badOn, \FFI::addr($plan), \FFI::addr($error));
                self::assertNotSame(0, $status);
                self::assertTrue(\FFI::isNull($plan));
                try {
                    \Openxcvr\Unified\Native::check($ffi, $status, $error);
                    self::fail("expected invalid_request for plan_control on=$badOn");
                } catch (XcvrError $e) {
                    self::assertSame('invalid_request', $e->kind);
                }

                $step = $ffi->new('openxcvr_unified_step *');
                $error = $ffi->new('openxcvr_unified_error *');
                $status = $ffi->openxcvr_unified_begin_control($handle, $concept, 2, $badOn, \FFI::addr($step), \FFI::addr($error));
                self::assertNotSame(0, $status);
                self::assertTrue(\FFI::isNull($step));
                try {
                    \Openxcvr\Unified\Native::check($ffi, $status, $error);
                    self::fail("expected invalid_request for begin_control on=$badOn");
                } catch (XcvrError $e) {
                    self::assertSame('invalid_request', $e->kind);
                }
            }
        } finally {
            $ffi->openxcvr_unified_close($handle);
            unset($keep);
        }
    }

}
