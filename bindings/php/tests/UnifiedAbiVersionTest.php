<?php
declare(strict_types=1);
namespace Openxcvr\Tests;

use Openxcvr\Unified\Native;
use PHPUnit\Framework\TestCase;

final class UnifiedAbiVersionTest extends TestCase
{
    private static function root(): string { return dirname(__DIR__, 3); }

    private static function builtLibrary(): string
    {
        $name = match (PHP_OS_FAMILY) {
            'Darwin' => 'libopenxcvr_unified.dylib',
            'Windows' => 'openxcvr_unified.dll',
            default => 'libopenxcvr_unified.so',
        };
        $library = getenv('OPENXCVR_UNIFIED_LIBRARY')
            ?: (getenv('CARGO_TARGET_DIR') ?: self::root() . '/target') . '/release/' . $name;
        self::assertFileExists($library, 'cargo build -p openxcvr-unified --release; set OPENXCVR_UNIFIED_LIBRARY to that library');
        return $library;
    }

    public function testMatchingAbiVersion(): void
    {
        $library = self::builtLibrary();
        putenv('OPENXCVR_UNIFIED_LIBRARY=' . $library);
        self::assertSame(1, Native::EXPECTED_ABI_VERSION);
        self::assertSame(Native::EXPECTED_ABI_VERSION, Native::library()->openxcvr_unified_abi_version());
    }

    public function testMismatchedAbiVersionFailsClosed(): void
    {
        foreach ([0, 2] as $reported) {
            [$stubLib, $cleanupDir] = $this->compileStubLibrary(
                "#include <stdint.h>\nuint32_t openxcvr_unified_abi_version(void) { return {$reported}u; }\n"
            );
            try {
                $this->assertChildLoadFailsClosed(
                    $stubLib,
                    "ABI version mismatch: expected 1, got {$reported}."
                );
            } finally {
                self::cleanupDir($cleanupDir);
            }
        }
    }

    public function testMissingAbiHandshakeSymbolFailsClosed(): void
    {
        // Library exports open_path but omits openxcvr_unified_abi_version:
        // handshake must fail closed before binding other entry points.
        [$stubLib, $cleanupDir] = $this->compileStubLibrary(
            "void openxcvr_unified_open_path(void) {}\n"
        );
        try {
            $this->assertChildLoadFailsClosed($stubLib, 'openxcvr_unified_abi_version');
        } finally {
            self::cleanupDir($cleanupDir);
        }
    }

    private function assertChildLoadFailsClosed(string $libraryPath, string $expectedMessage): void
    {
        $validLibrary = self::builtLibrary();
        $srcDir = dirname(__DIR__) . '/src';
        $script = <<<'PHP'
declare(strict_types=1);
[$srcDir, $expected, $valid] = array_slice($argv, 1);
spl_autoload_register(static function (string $class) use ($srcDir): void {
    if (str_starts_with($class, 'Openxcvr\\')) {
        require $srcDir . '/' . str_replace('\\', '/', substr($class, strlen('Openxcvr\\'))) . '.php';
    }
});
try {
    \Openxcvr\Unified\Native::library();
    fwrite(STDERR, "Unexpected Native::library() success\n");
    exit(1);
} catch (\Openxcvr\Unified\LibraryNotFoundError $first) {
    if (!str_contains($first->getMessage(), $expected)) {
        fwrite(STDERR, "Missing expected error fragment: {$expected}\nActual: {$first->getMessage()}\n");
        exit(1);
    }
}
// Failure must remain sticky even if OPENXCVR_UNIFIED_LIBRARY changes to a valid library.
putenv('OPENXCVR_UNIFIED_LIBRARY=' . $valid);
try {
    \Openxcvr\Unified\Native::library();
    fwrite(STDERR, "Unexpected sticky retry success\n");
    exit(1);
} catch (\Openxcvr\Unified\LibraryNotFoundError $again) {
    if ($again !== $first) {
        fwrite(STDERR, "Native load failure was not sticky\n");
        exit(1);
    }
}
PHP;
        $env = getenv();
        $env['OPENXCVR_UNIFIED_LIBRARY'] = $libraryPath;
        $cmd = [PHP_BINARY, '-d', 'ffi.enable=1', '-r', $script, '--', $srcDir, $expectedMessage, $validLibrary];
        $proc = proc_open($cmd, [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, $env);
        self::assertIsResource($proc, 'Cannot launch PHP child process for ABI test.');
        fclose($pipes[0]);
        $stdout = stream_get_contents($pipes[1]);
        $stderr = stream_get_contents($pipes[2]);
        fclose($pipes[1]);
        fclose($pipes[2]);
        self::assertSame(0, proc_close($proc), $stdout . $stderr);
    }

    /** @return array{0: string, 1: string} */
    private function compileStubLibrary(string $source): array
    {
        if (PHP_OS_FAMILY !== 'Linux' && PHP_OS_FAMILY !== 'Darwin') {
            self::markTestSkipped('Compiled shared-library ABI stub requires Linux or macOS.');
        }
        $tmpDir = sys_get_temp_dir() . '/openxcvr-php-abi-' . bin2hex(random_bytes(8));
        self::assertTrue(@mkdir($tmpDir, 0700, true), "Cannot create $tmpDir");
        $src = $tmpDir . '/abi_stub.c';
        $ext = PHP_OS_FAMILY === 'Darwin' ? 'dylib' : 'so';
        $lib = $tmpDir . '/libopenxcvr_abi_stub.' . $ext;
        self::assertNotFalse(file_put_contents($src, $source), "Cannot write $src");
        $cmd = PHP_OS_FAMILY === 'Darwin'
            ? ['cc', '-dynamiclib', '-o', $lib, $src]
            : ['cc', '-shared', '-fPIC', '-o', $lib, $src];
        $proc = @proc_open($cmd, [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
        if (!is_resource($proc)) {
            self::cleanupDir($tmpDir);
            self::markTestSkipped('C compiler (cc) is unavailable.');
        }
        fclose($pipes[0]);
        $stdout = stream_get_contents($pipes[1]);
        $stderr = stream_get_contents($pipes[2]);
        fclose($pipes[1]);
        fclose($pipes[2]);
        if (proc_close($proc) !== 0 || !is_file($lib)) {
            self::cleanupDir($tmpDir);
            self::fail("Failed compiling ABI stub library:\n" . $stdout . $stderr);
        }
        return [$lib, $tmpDir];
    }

    private static function cleanupDir(string $dir): void
    {
        if (!is_dir($dir)) {
            return;
        }
        foreach (glob($dir . '/*') ?: [] as $file) {
            @unlink($file);
        }
        @rmdir($dir);
    }
}
