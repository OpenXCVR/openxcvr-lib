<?php
declare(strict_types=1);

// Run with php -d ffi.enable=1 bindings/php/tests/native_discovery.php.
// Deliberately independent of Composer and PHPUnit.
use Openxcvr\OpenxcvrDecoder;
use Openxcvr\Unified\{LibraryNotFoundError, Native, Xcvr};

function checkDiscovery(bool $condition, string $message): void
{
    if (!$condition) { throw new RuntimeException($message); }
}

if (($argv[1] ?? '') === '--child') {
    [, , $case, $package, $stem, $expected, $valid] = $argv;
    // proc_open can drop empty environment values; set this one in the child.
    if ($case === 'empty override') { putenv('OPENXCVR_UNIFIED_LIBRARY='); }
    spl_autoload_register(static function (string $class) use ($package): void {
        if (str_starts_with($class, 'Openxcvr\\')) {
            require $package . '/src/' . str_replace('\\', '/', substr($class, strlen('Openxcvr\\'))) . '.php';
        }
    });
    checkDiscovery(class_exists(Xcvr::class), 'Unified class must autoload without native code.');
    if ($expected === 'legacy') {
        $decoded = OpenxcvrDecoder::decodeSff8472(file_get_contents($stem . '.a0h.bin'), file_get_contents($stem . '.a2h.bin'));
        checkDiscovery($decoded['identity']['vendor_name'] === 'FINISAR CORP.', 'Legacy decode failed.');
    } elseif ($expected === 'success') {
        checkDiscovery(Native::library()->openxcvr_unified_abi_version() === Native::EXPECTED_ABI_VERSION, 'Wrong native ABI version.');
        $handle = Xcvr::openPath($stem);
        try {
            checkDiscovery($handle->identity()->vendor_name === 'FINISAR CORP.', 'Wrong native decode result.');
        } finally { $handle->close(); }
    } else {
        try {
            Xcvr::openPath($stem)->close();
            throw new RuntimeException('Unexpected native open success.');
        } catch (LibraryNotFoundError $first) {
            foreach ([$expected, 'OPENXCVR_UNIFIED_LIBRARY', 'cargo build -p openxcvr-unified --release', 'ffi.enable'] as $part) {
                checkDiscovery(str_contains($first->getMessage(), $part), $first->getMessage());
            }
        }
        putenv('OPENXCVR_UNIFIED_LIBRARY=' . $valid);
        try {
            Xcvr::openPath($stem)->close();
            throw new RuntimeException('Unexpected retry success after a sticky load failure.');
        } catch (LibraryNotFoundError $again) {
            checkDiscovery($again === $first, 'Native load failure was not sticky.');
        }
    }
    return;
}

function copyDiscoveryTree(string $source, string $destination): void
{
    checkDiscovery(mkdir($destination, 0700, true), "Cannot create $destination");
    foreach (new DirectoryIterator($source) as $entry) {
        if ($entry->isDot()) { continue; }
        $path = $destination . '/' . $entry->getFilename();
        if ($entry->isDir()) {
            copyDiscoveryTree($entry->getPathname(), $path);
        } else {
            checkDiscovery(copy($entry->getPathname(), $path), "Cannot copy $path");
        }
    }
}

$root = dirname(__DIR__, 3);
$stem = $root . '/tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0';
$name = match (PHP_OS_FAMILY) {
    'Darwin' => 'libopenxcvr_unified.dylib',
    'Windows' => 'openxcvr_unified.dll',
    default => 'libopenxcvr_unified.so',
};
$library = realpath(getenv('OPENXCVR_UNIFIED_LIBRARY') ?: (getenv('CARGO_TARGET_DIR') ?: $root . '/target') . '/release/' . $name);
checkDiscovery($library !== false && is_file($library), 'Build the required library: cargo build -p openxcvr-unified --release');
$env = getenv();
foreach (['OPENXCVR_UNIFIED_LIBRARY', 'LD_LIBRARY_PATH', 'LD_PRELOAD', 'LD_AUDIT', 'DYLD_LIBRARY_PATH',
          'DYLD_FALLBACK_LIBRARY_PATH', 'DYLD_INSERT_LIBRARIES', 'DYLD_IMAGE_SUFFIX'] as $key) {
    unset($env[$key]);
}
$scratch = sys_get_temp_dir() . '/openxcvr-discovery-' . bin2hex(random_bytes(8));
checkDiscovery(mkdir($scratch, 0700), "Cannot create $scratch");
try {
    $package = $scratch . '/package';
    $cwd = $scratch . '/cwd';
    $loader = $scratch . '/loader';
    copyDiscoveryTree(dirname(__DIR__) . '/src', $package . '/src');
    foreach ([$cwd, $loader, $package . '/native'] as $dir) {
        checkDiscovery(mkdir($dir, 0700), "Cannot create $dir");
    }
    $stage = static function (string $dir) use ($library, $name): void {
        checkDiscovery(copy($library, "$dir/$name"), "Cannot stage a library in $dir");
    };
    $run = static function (string $case, string $expected, array $overrides = []) use ($env, $package, $stem, $library, $cwd): void {
        $ffi = $case === 'legacy' ? 'ffi.enable=0' : 'ffi.enable=1';
        $command = [PHP_BINARY, '-d', $ffi, __FILE__, '--child', $case, $package, $stem, $expected, $library];
        $proc = proc_open($command, [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['redirect', 1]], $pipes, $cwd, $overrides + $env);
        checkDiscovery(is_resource($proc), "Cannot launch $case subprocess.");
        fclose($pipes[0]);
        $output = stream_get_contents($pipes[1]);
        fclose($pipes[1]);
        checkDiscovery(proc_close($proc) === 0, "$case failed:\n$output");
        echo "$case passed\n";
    };

    $stage($package . '/native');
    $run('installed', 'success');
    $missing = "$scratch/missing/$name";
    $run('invalid override', $missing, ['OPENXCVR_UNIFIED_LIBRARY' => $missing]);
    $bad = "$scratch/$name";
    checkDiscovery(file_put_contents($bad, 'not a shared library') !== false, 'Cannot stage unusable library.');
    $run('unusable override', $bad, ['OPENXCVR_UNIFIED_LIBRARY' => $bad]);
    if (PHP_OS_FAMILY === 'Linux' || PHP_OS_FAMILY === 'Darwin') {
        $compileStub = static function (string $label, string $code) use ($scratch, $name): string {
            $stubC = "$scratch/$label.c";
            $stubLib = "$scratch/{$label}_" . $name;
            checkDiscovery(file_put_contents($stubC, $code) !== false, "Cannot write $label library source.");
            $cc = PHP_OS_FAMILY === 'Darwin'
                ? ['cc', '-dynamiclib', '-o', $stubLib, $stubC]
                : ['cc', '-shared', '-fPIC', '-o', $stubLib, $stubC];
            $ccProc = proc_open($cc, [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['redirect', 1]], $ccPipes);
            checkDiscovery(is_resource($ccProc), "Cannot launch C compiler for $label test.");
            fclose($ccPipes[0]);
            $ccOut = stream_get_contents($ccPipes[1]);
            fclose($ccPipes[1]);
            checkDiscovery(proc_close($ccProc) === 0 && is_file($stubLib), "Cannot compile $label library:\n$ccOut");
            return $stubLib;
        };
        $stubLib = $compileStub('incomplete', "int openxcvr_not_a_unified_symbol(void) { return 0; }\n");
        $run('incomplete symbols override', $stubLib, ['OPENXCVR_UNIFIED_LIBRARY' => $stubLib]);
        $noHandshakeLib = $compileStub('no_abi_handshake', "void openxcvr_unified_open_path(void) {}\n");
        $run('missing abi handshake override', 'openxcvr_unified_abi_version', ['OPENXCVR_UNIFIED_LIBRARY' => $noHandshakeLib]);
        $mismatchLib = $compileStub('abi_mismatch', "#include <stdint.h>\nuint32_t openxcvr_unified_abi_version(void) { return 2u; }\n");
        $run('abi mismatch override', 'ABI version mismatch: expected 1, got 2.', ['OPENXCVR_UNIFIED_LIBRARY' => $mismatchLib]);
    }
    $run('empty override', "OPENXCVR_UNIFIED_LIBRARY=''");
    checkDiscovery(unlink("$package/native/$name"), 'Cannot remove the staging library.');

    $run('valid override', 'success', ['OPENXCVR_UNIFIED_LIBRARY' => $library]);
    $stage($loader);
    $loaderEnv = match (PHP_OS_FAMILY) {
        'Darwin' => ['DYLD_LIBRARY_PATH' => $loader],
        'Windows' => ['PATH' => $loader . PATH_SEPARATOR . ($env['PATH'] ?? '')],
        default => ['LD_LIBRARY_PATH' => $loader],
    };
    $run('platform loader', 'success', $loaderEnv);
    if (PHP_OS_FAMILY === 'Darwin') {
        $run('dyld redirect', 'dyld mapped a different library', $loaderEnv + ['OPENXCVR_UNIFIED_LIBRARY' => $bad]);
    }
    $run('missing library', $name);
    $stage($cwd);
    $run('CWD ignored', $name);
    $run('legacy', 'legacy');
} finally {
    $entries = new RecursiveIteratorIterator(new RecursiveDirectoryIterator($scratch, FilesystemIterator::SKIP_DOTS), RecursiveIteratorIterator::CHILD_FIRST);
    foreach ($entries as $entry) {
        $entry->isDir() ? rmdir($entry->getPathname()) : unlink($entry->getPathname());
    }
    rmdir($scratch);
}
