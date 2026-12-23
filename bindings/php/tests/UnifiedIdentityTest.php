<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use PHPUnit\Framework\TestCase;
use Openxcvr\Unified\{Xcvr, XcvrError, Transport, CanonicalJson, Decode};
use Openxcvr\Unified\Generated\{Types, Identity, Media, Standard, Capabilities, Value, DateCode, Dbm, Lane};

final class UnifiedIdentityTest extends TestCase
{
    private const STEMS = ['sff-8472/finisar-ftlx8571d3bcl-mup0wb0', 'sff-8636/finisar-ftlc9551repm-100g-sr4', 'cmis/fboss-cmis-5-3-osfp-800g-zr'];
    private static function root(): string { return dirname(__DIR__, 3); }
    protected function setUp(): void
    {
        $library = getenv('OPENXCVR_UNIFIED_LIBRARY') ?: (getenv('CARGO_TARGET_DIR') ?: self::root() . '/target') . '/release/libopenxcvr_unified.so';
        self::assertFileExists($library, 'cargo build -p openxcvr-unified --release; set OPENXCVR_UNIFIED_LIBRARY to that library');
        putenv('OPENXCVR_UNIFIED_LIBRARY=' . $library);
    }
    public static function image(string $stem): string
    {
        $path = self::root() . '/tests/fixtures/' . $stem;
        return str_starts_with($stem, 'sff-8472/') ? file_get_contents($path . '.a0h.bin') : file_get_contents($path . '.lower.bin') . file_get_contents($path . '.page-00h.bin');
    }
    private function raw(Xcvr $h, string $operation, ?string $concept = null, ?string $area = null): string
    {
        return (new \ReflectionMethod(Xcvr::class, 'query'))->invoke($h, $operation, $concept, $area ?? ($operation === 'read_area' ? 'identity' : null));
    }
    private function invalid(callable $call): void
    {
        try { $call(); self::fail('Expected invalid_data.'); }
        catch (XcvrError $e) { self::assertSame('invalid_data', $e->kind); }
    }
    public function testIndependentGoldensAndRoundTrips(): void
    {
        foreach (self::STEMS as $i => $stem) {
            $golden = json_decode(file_get_contents(self::root() . '/tests/golden/' . $stem . '.json'), true, 512, JSON_THROW_ON_ERROR);
            $page01 = str_starts_with($stem, 'cmis/')
                ? file_get_contents(self::root() . '/tests/fixtures/' . $stem . '.page-01h.bin') : null;
            $page13 = $page01 === null ? null
                : file_get_contents(self::root() . '/tests/fixtures/' . $stem . '.page-13h.bin');
            $page2f = $page01 === null ? null
                : file_get_contents(self::root() . '/tests/fixtures/' . $stem . '.page-2fh.bin');
            $t = new UnifiedFixtureTransport(self::image($stem), $page01, $page13, $page2f);
            $handles = [Xcvr::openPath(self::root() . '/tests/fixtures/' . $stem), Xcvr::openBytes(self::image($stem)), Xcvr::openTransport($t)];
            $expected = null;
            foreach ($handles as $h) {
                try {
                    $id = $h->identity(); $s = $h->standard();
                    self::assertEquals($s, $id->standard);
                    self::assertSame(explode('/', $stem)[0], $s->family);
                    self::assertSame([3, 7, 0x53][$i], $s->reported_revision);
                    self::assertSame(['10.2', '2.5', '5.3'][$i], $s->decoded_revision);
                    self::assertFalse($s->assumed);
                    foreach (['vendor_name' => 'vendor_name', 'vendor_oui' => 'vendor_oui', 'part_number' => 'vendor_pn', 'serial_number' => 'vendor_sn'] as $field => $key) { self::assertSame($golden['identity'][$key], $id->$field); }
                    self::assertSame($golden['identity']['vendor_rev'] ?? 'A', $id->hardware_revision);
                    self::assertSame($golden['module']['identifier']['name'], $id->form_factor->name);
                    self::assertSame($id->form_factor->name, $id->form_factor->unified);
                    $date = $golden['identity']['date_code'];
                    self::assertSame(2000 + (int)substr($date, 0, 2), $id->date_code->year);
                    self::assertSame((int)substr($date, 2, 2), $id->date_code->month);
                    self::assertSame((int)substr($date, 4, 2), $id->date_code->day);
                    self::assertNull($id->date_code->lot); self::assertNull($id->clei);
                    foreach ([[$id, 'read_area', null], [$s, 'get_standard', null], [$h->capabilities(), 'list_capabilities', null], [$h->get('vendor_name'), 'get_value', 'vendor_name']] as [$result, $op, $concept]) {
                        $raw = $this->raw($h, $op, $concept);
                        self::assertSame($raw, CanonicalJson::encode($result->toJson()));
                        self::assertEquals($result, $result::fromJson($raw));
                    }
                    $encoded = CanonicalJson::encode($id);
                    if ($expected !== null) { self::assertSame($expected, $encoded); }
                    $expected = $encoded;
                    self::assertSame($id->vendor_name, $h->get('vendor_name')->value);
                    self::assertTrue($h->supports('vendor_name')->supported);
                    self::assertCount(count(Types::CONCEPT_CODES), $h->capabilities()->capabilities);
                    self::assertTrue((new \ReflectionClass($id))->isReadOnly());
                } finally { $h->close(); $h->close(); }
            }
        }
    }
    public function testCmis53LaserTemperature(): void
    {
        $h = Xcvr::openPath(self::root() . '/tests/fixtures/' . self::STEMS[2]);
        try {
            $r = $h->readings();
            self::assertSame(45.3203125, $r->laser_temperature_c);
            self::assertNull($r->tec_current_ma);
            self::assertSame(45.3203125, $h->get('laser_temperature_c')->value);
            self::assertTrue($h->supports('laser_temperature_c')->supported);
            self::assertFalse($h->supports('tec_current_ma')->supported);
            self::assertSame($this->raw($h, 'read_area', null, 'readings'), CanonicalJson::encode($r->toJson()));
        } finally { $h->close(); }
    }
    public function testNamedDateCode(): void
    {
        $data = self::image(self::STEMS[2]);
        $assumed = substr_replace($data, "\x5f", 1, 1);
        foreach ([
            [Xcvr::openTransport(new UnifiedFixtureTransport($assumed), true), new Standard('cmis', 0x5f, '5.4', true), 31],
            [Xcvr::openBytes($data), new Standard('cmis', 0x53, '5.3', false), 31],
            [Xcvr::openBytes(substr($data, 0, 187)), new Standard('cmis', 0x53, '5.3', false), null],
        ] as [$handle, $standard, $day]) {
            try {
                $result = $handle->get('date_code');
                self::assertSame('date_code', $result->concept);
                self::assertEquals($standard, $result->standard);
                self::assertInstanceOf(DateCode::class, $result->value);
                self::assertSame(2025, $result->value->year);
                self::assertSame(3, $result->value->month);
                self::assertSame($day, $result->value->day);
                self::assertNull($result->value->lot);
                self::assertSame($this->raw($handle, 'get_value', 'date_code'), CanonicalJson::encode($result->toJson()));
            } finally { $handle->close(); }
        }
    }
    public function testStrictDecoding(): void
    {
        $h = Xcvr::openBytes(self::image(self::STEMS[0]));
        $raw = $this->raw($h, 'read_area'); $h->close();
        foreach ([
            fn($o) => $o->extra = 1,
            fn($o) => $o->values->extra = 1,
            function ($o) { unset($o->standard); },
            fn($o) => $o->values->vendor_name = null,
            fn($o) => $o->values->vendor_name = 3,
            fn($o) => $o->standard->assumed = 1,
            fn($o) => $o->values->form_factor->unified = 'bogus',
            fn($o) => $o->values->date_code->year = true,
            fn($o) => $o->values->date_code->year = 1e30,
        ] as $mutate) {
            $obj = json_decode($raw, false, 512, JSON_THROW_ON_ERROR); $mutate($obj);
            $this->invalid(fn() => Identity::fromJson(json_encode($obj, JSON_THROW_ON_ERROR)));
        }
        $this->invalid(fn() => Identity::fromJson(str_replace('"vendor_name":', '"vendor_name":"duplicate","vendor_name":', $raw)));
        $this->invalid(fn() => Standard::fromJson('{"family":"sff-8472","reported_revision":3,"decoded_revision":"10.2","assumed":false,"assumed":false}'));
        $this->invalid(fn() => Dbm::fromJson('{"no_power":false}'));
        $this->invalid(fn() => Standard::fromJson('{"\\u0000":1}'));
        $this->invalid(fn() => Standard::fromJson('{"family":"x"} trailing'));
        $this->invalid(fn() => Standard::fromJson("\xff"));
        $this->invalid(fn() => CanonicalJson::encode(9007199254740993));
        $this->invalid(fn() => Value::fromJson('{"concept":"vendor_name","standard":null,"value":"x"}'));
        $this->invalid(fn() => Standard::fromJson('{"family":"\\ud800","reported_revision":3,"decoded_revision":"10.2","assumed":false}'));
        self::assertSame([], Decode::value([], ['kind' => 'text', 'list' => true]));
        self::assertSame([], Decode::value([], ['kind' => 'text', 'lane' => true]));
        $this->invalid(fn() => Decode::value(null, ['kind' => 'text', 'list' => true]));
        // A nested member is a JSON value, never JSON text: a string carrying a
        // valid object is mistyped at every depth (Go and Python reject it too).
        $std = json_decode($raw)->standard; $stdText = json_encode(json_encode($std));
        $value = fn(string $concept, string $v) => '{"concept":"' . $concept . '","standard":' . json_encode($std) . ',"value":' . $v . '}';
        foreach ([
            fn() => Identity::fromJson(str_replace(json_encode($std), $stdText, $raw)),
            fn() => Capabilities::fromJson('{"capabilities":[],"standard":' . $stdText . '}'),
            fn() => Value::fromJson('{"concept":"vendor_name","standard":' . $stdText . ',"value":"x"}'),
            fn() => Value::fromJson($value('date_code', json_encode('{"year":2020}'))),
            fn() => Value::fromJson($value('form_factor', json_encode('{"name":"QSFP28","unified":null}'))),
        ] as $nested) { $this->invalid($nested); }
    }
    public function testCountsRecoverBinary64Integers(): void
    {
        // Independent exact integer vs canonical spelling pairs; last is the
        // greatest binary64 integer strictly below 2^63 (PHP_INT_MAX ceiling).
        foreach ([['9007199254740992', 9007199254740992], ['9007199254740994', 9007199254740994], ['1152921504606847000', 1152921504606846976], ['9223372036854775000', 9223372036854774784]] as [$literal, $exact]) {
            $input = '{"concept":"date_code.year","standard":{"assumed":false,"decoded_revision":"5.3","family":"cmis","reported_revision":83},"value":' . $literal . '}';
            $value = Value::fromJson($input);
            self::assertSame($exact, $value->value);
            self::assertSame($input, CanonicalJson::encode($value->toJson()));
        }
        // 2^53+1 has no binary64 value of its own (it rounds to 2^53): the library
        // never emits it, so it is rejected, as the Go decoder rejects it.
        foreach (['9007199254740993', '1152921504606846976', '9223372036854776000', '-1', '1.0', '1e3'] as $bad) {
            $this->invalid(fn() => Value::fromJson('{"concept":"date_code.year","standard":{"assumed":false,"decoded_revision":"5.3","family":"cmis","reported_revision":83},"value":' . $bad . '}'));
        }
    }
    public function testCanonicalNumberVectors(): void
    {
        $vectors = [
            [0.0, '0'], [-0.0, '0'], [1.0, '1'], [-1.0, '-1'], [0.1, '0.1'],
            [1e21, '1e+21'], [1e20, '100000000000000000000'], [1e-6, '0.000001'], [1e-7, '1e-7'],
            [123456789012345680000.0, '123456789012345680000'], [5e-324, '5e-324'],
            [1.7976931348623157e308, '1.7976931348623157e+308'], [0.000001234, '0.000001234'],
            [1.5e-10, '1.5e-10'], [333333333.3333333, '333333333.3333333'], [1e30, '1e+30'],
            [4.5, '4.5'], [2e-3, '0.002'], [1e-27, '1e-27'], [9007199254740992.0, '9007199254740992'],
            [-9007199254740992.0, '-9007199254740992'], [295147905179352830000.0, '295147905179352830000'],
            [9.999999999999997e22, '9.999999999999997e+22'], [1e23, '1e+23'], [1.0000000000000001e23, '1.0000000000000001e+23'],
            [999999999999999700000.0, '999999999999999700000'], [999999999999999900000.0, '999999999999999900000'],
            [9.999999999999997e-7, '9.999999999999997e-7'], [0.000001, '0.000001'],
            [333333333.3333332, '333333333.3333332'], [333333333.33333325, '333333333.33333325'],
            [333333333.3333334, '333333333.3333334'], [333333333.33333343, '333333333.33333343'],
            [-0.0000033333333333333333, '-0.0000033333333333333333'], [1424953923781206.2, '1424953923781206.2'],
        ];
        foreach ($vectors as [$number, $expected]) { self::assertSame($expected, CanonicalJson::encode($number), sprintf('%.17g', $number)); }
        foreach ([NAN, INF, -INF, "\xff"] as $bad) { $this->invalid(fn() => CanonicalJson::encode($bad)); }
        self::assertSame('"\\b\\t\\n\\f\\r\\u000f\\u001f\\"\\\\/Ä' . "\u{2028}" . '"', CanonicalJson::encode("\x08\t\n\x0c\r\x0f\x1f\"\\/Ä\u{2028}"));
        self::assertSame('{"😀":"first","דּ":"last"}', CanonicalJson::encode((object)['דּ' => 'last', '😀' => 'first']));
        $original = ini_get('serialize_precision'); ini_set('serialize_precision', '3');
        try { self::assertSame('333333333.3333333', CanonicalJson::encode(333333333.3333333)); self::assertSame('3', ini_get('serialize_precision')); }
        finally { ini_set('serialize_precision', $original); }
    }
    public function testTransportFailuresAndRecovery(): void
    {
        foreach ([new \RuntimeException('sentinel'), new \Error("bad\xff\0message"), new \RuntimeException(str_repeat('😀', 2000) . "\0")] as $original) {
            $t = new UnifiedFixtureTransport(self::image(self::STEMS[0]));
            $t->action = static function () use ($original) { throw $original; };
            try { Xcvr::openTransport($t); self::fail('Expected transport failure.'); }
            catch (XcvrError $e) { self::assertSame('transport', $e->kind); self::assertSame($original, $e->getPrevious()); self::assertNotNull($e->subject); self::assertStringNotContainsString("\0", $e->getMessage()); self::assertSame(1, preg_match('//u', $e->getMessage())); }
            $t->action = null; $h = Xcvr::openTransport($t);
            $t->action = static function () use ($original) { throw $original; };
            try { $h->identity(); self::fail('Expected transport failure.'); }
            catch (XcvrError $e) { self::assertSame('transport', $e->kind); self::assertSame($original, $e->getPrevious()); }
            $t->action = null; self::assertSame('FINISAR CORP.', $h->identity()->vendor_name); $h->close();
        }
        $t = new UnifiedFixtureTransport(self::image(self::STEMS[0])); $t->short = true;
        try { Xcvr::openTransport($t); self::fail('Expected short read failure.'); }
        catch (XcvrError $e) { self::assertSame('transport', $e->kind); self::assertStringContainsString('requested 2', $e->getMessage()); self::assertStringContainsString('returned 1', $e->getMessage()); }
    }
    public function testTransportReentryAndParity(): void
    {
        $t = new UnifiedFixtureTransport(self::image(self::STEMS[0]));
        $h = Xcvr::openTransport($t); $direct = Xcvr::openBytes(self::image(self::STEMS[0]));
        foreach ([fn() => $h->identity(), fn() => $h->standard(), fn() => $h->get('vendor_name'), fn() => $h->supports('vendor_name'), fn() => $h->capabilities(), fn() => $h->close()] as $operation) {
            $seen = false;
            $t->action = function () use ($operation, &$seen) {
                try { $operation(); self::fail('Expected immediate re-entry rejection.'); }
                catch (XcvrError $e) { self::assertSame('invalid_request', $e->kind); $seen = true; }
            };
            self::assertSame('FINISAR CORP.', $h->identity()->vendor_name); self::assertTrue($seen);
        }
        $t->action = null;
        foreach ([['get_value', 'vendor_name'], ['check_support', 'vendor_name'], ['list_capabilities', null]] as [$op, $c]) { self::assertSame($this->raw($direct, $op, $c), $this->raw($h, $op, $c)); }
        $h->close(); $h->close(); $direct->close();
        try { $h->identity(); self::fail('Expected closed error.'); } catch (XcvrError $e) { self::assertSame('invalid_request', $e->kind); }
    }
    public function testMediaReachIsARealNestedResult(): void
    {
        $image = self::image(self::STEMS[0]);
        $image[2] = "\x21";
        $image = substr_replace($image, "\0\0\0\0\0\x04\0\0", 3, 8);
        $image[19] = "\x86";
        $image[60] = "\x01";
        $image[61] = "\0";
        $image[94] = "\x09";
        $image[63] = chr(array_sum(unpack('C*', substr($image, 0, 63))) & 0xff);
        $image[95] = chr(array_sum(unpack('C*', substr($image, 64, 31))) & 0xff);
        $h = Xcvr::openBytes($image);
        try {
            $media = $h->media();
            self::assertSame(60.0, $media->reach->cable_additional);
            self::assertNull($media->reach->om3);
            self::assertSame($this->raw($h, 'read_area', null, 'media'), CanonicalJson::encode($media->toJson()));
        } finally { $h->close(); }
    }

    public function testKnownFixtureConnectorAndIdentityStillOpens(): void
    {
        // A0h[2]=0x07 LC, QSFP flat[130]=0x0C MPO 1x12, OSFP flat[203]=0x07 LC.
        $expected = [
            self::STEMS[0] => ['lc', 'lc'],
            self::STEMS[1] => ['mpo_1x12', 'mpo_1x12'],
            self::STEMS[2] => ['lc', 'lc'],
        ];
        foreach ($expected as $stem => [$name, $unified]) {
            foreach ([Xcvr::openPath(self::root() . '/tests/fixtures/' . $stem), Xcvr::openBytes(self::image($stem))] as $h) {
                try {
                    self::assertNotSame('', $h->identity()->vendor_name);
                    $media = $h->media();
                    self::assertSame($name, $media->connector->name);
                    self::assertSame($unified, $media->connector->unified);
                    $raw = $this->raw($h, 'read_area', null, 'media');
                    self::assertSame($raw, CanonicalJson::encode($media->toJson()));
                    self::assertEquals($media, Media::fromJson($raw));
                } finally { $h->close(); }
            }
            $closed = Xcvr::openBytes(self::image($stem));
            $closed->close();
            try { $closed->media(); self::fail('Expected closed error.'); }
            catch (XcvrError $e) { self::assertSame('invalid_request', $e->kind); }
        }
    }
    public function testWithoutLibraryAndWithoutFfi(): void
    {
        // The last case is a library that loads but lacks the entry points: the
        // missing symbol must still be an actionable LibraryNotFoundError.
        [$stubLib, $cleanupDir] = self::sharedLibraryWithoutUnifiedSymbols();
        try {
            foreach ([[[], 'missing', '/missing/unified-t16.so'], [['-n'], 'no-ffi', '/missing/unified-t16.so'], [['-d', 'ffi.enable=false'], 'missing', '/missing/unified-t16.so'], [[], 'symbol', $stubLib]] as [$flags, $mode, $library]) {
                $cmd = [PHP_BINARY, ...$flags, __DIR__ . '/unified_without_native.php', $mode];
                $env = getenv(); $env['OPENXCVR_UNIFIED_LIBRARY'] = $library;
                $proc = proc_open($cmd, [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, $env);
                $stdout = stream_get_contents($pipes[1]); $stderr = stream_get_contents($pipes[2]); fclose($pipes[1]); fclose($pipes[2]);
                self::assertSame(0, proc_close($proc), $stdout . $stderr);
                self::assertStringContainsString('Legacy decoder works', $stdout);
            }
        } finally {
            if ($cleanupDir !== null && is_dir($cleanupDir)) {
                foreach (glob($cleanupDir . '/*') ?: [] as $f) { @unlink($f); }
                @rmdir($cleanupDir);
            }
        }
    }

    /** @return array{0: string, 1: ?string} */
    private static function sharedLibraryWithoutUnifiedSymbols(): array
    {
        if (PHP_OS_FAMILY === 'Linux' || PHP_OS_FAMILY === 'Darwin') {
            $tmpDir = sys_get_temp_dir() . '/openxcvr-php-symbol-' . bin2hex(random_bytes(8));
            if (@mkdir($tmpDir, 0700, true)) {
                $src = $tmpDir . '/incomplete.c';
                $ext = PHP_OS_FAMILY === 'Darwin' ? 'dylib' : 'so';
                $lib = $tmpDir . '/libopenxcvr_incomplete.' . $ext;
                if (file_put_contents($src, "int openxcvr_not_a_unified_symbol(void) { return 0; }\n") !== false) {
                    $cmd = PHP_OS_FAMILY === 'Darwin'
                        ? ['cc', '-dynamiclib', '-o', $lib, $src]
                        : ['cc', '-shared', '-fPIC', '-o', $lib, $src];
                    $proc = @proc_open($cmd, [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
                    if (is_resource($proc)) {
                        fclose($pipes[0]);
                        stream_get_contents($pipes[1]); fclose($pipes[1]);
                        stream_get_contents($pipes[2]); fclose($pipes[2]);
                        if (proc_close($proc) === 0 && is_file($lib)) {
                            return [$lib, $tmpDir];
                        }
                    }
                }
                foreach (glob($tmpDir . '/*') ?: [] as $f) { @unlink($f); }
                @rmdir($tmpDir);
            }
        }
        $candidates = PHP_OS_FAMILY === 'Darwin'
            ? ['/usr/lib/libSystem.B.dylib', '/usr/lib/libz.dylib']
            : [
                '/lib/x86_64-linux-gnu/libc.so.6',
                '/usr/lib/x86_64-linux-gnu/libc.so.6',
                '/lib/aarch64-linux-gnu/libc.so.6',
                '/usr/lib/aarch64-linux-gnu/libc.so.6',
                '/lib64/libc.so.6',
                '/usr/lib64/libc.so.6',
                '/lib/libc.so.6',
            ];
        foreach ($candidates as $path) {
            if (is_file($path)) {
                return [$path, null];
            }
        }
        if (PHP_OS_FAMILY === 'Linux' && is_file('/proc/self/maps')) {
            foreach (file('/proc/self/maps') ?: [] as $line) {
                if (preg_match('#(/[^ \n]+/libc\.so\.6)$#', trim($line), $m) === 1 && is_file($m[1])) {
                    return [$m[1], null];
                }
            }
        }
        self::fail('Could not build or locate a regular shared library file without unified symbols.');
    }
}

final class UnifiedFixtureTransport implements Transport
{
    public ?\Closure $action = null;
    public bool $short = false;
    public function __construct(private string $data, private ?string $page01 = null, private ?string $page13 = null, private ?string $page2f = null) {}
    public function read(int $slaveAddr, int $page, int $bank, int $offset, int $length): string
    {
        if ($this->action !== null) { ($this->action)(); }
        // CMIS 5.3 Page 01h: bank count, laser observable, RX type, status controls/flags, monitor and CDR support.
        if ($this->page01 !== null && [$slaveAddr, $bank, $page] === [0x50, 0, 1] &&
            (($length === 1 && in_array($offset, [142, 145, 151, 155], true)) ||
             ($offset >= 157 && $offset + $length <= 163))) {
            return substr($this->page01, $offset - 128, $this->short ? $length - 1 : $length);
        }
        // Diagnostics capabilities read only these Page 13h advertisement bytes.
        if ($this->page13 !== null && [$slaveAddr, $bank, $page] === [0x50, 0, 0x13] &&
            $length === 1 && in_array($offset, [129, 130], true)) {
            return substr($this->page13, $offset - 128, $this->short ? $length - 1 : $length);
        }
        // A live capability query uses the VDM advertisement, not descriptor or sample reads.
        if ($this->page2f !== null && [$slaveAddr, $bank, $page, $offset, $length] === [0x50, 0, 0x2f, 128, 1]) {
            return substr($this->page2f, 0, $this->short ? 0 : 1);
        }
        if ($page !== 0 || $bank !== 0 || !in_array($slaveAddr, [0x50, 0xa0], true)) { throw new \RuntimeException('Unexpected fixture read.'); }
        return substr($this->data, $offset, $this->short ? $length - 1 : $length);
    }
}
