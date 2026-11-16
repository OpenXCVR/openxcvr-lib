<?php
declare(strict_types=1);
require __DIR__ . '/../vendor/autoload.php';
use Openxcvr\Unified\{Xcvr, LibraryNotFoundError};
if (($argv[1] ?? '') === 'no-ffi' && extension_loaded('ffi')) { throw new RuntimeException('Expected no FFI under php -n.'); }
$stem = __DIR__ . '/../../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0';
$result = Openxcvr\OpenxcvrDecoder::decodeSff8472(file_get_contents($stem . '.a0h.bin'), file_get_contents($stem . '.a2h.bin'));
if ($result['identity']['vendor_name'] !== 'FINISAR CORP.') { throw new RuntimeException('Legacy decoder did not work.'); }
// Public generated classes autoload individually without native code.
foreach (['Types', 'Identity', 'DateCode', 'Standard', 'Capability', 'Capabilities', 'Value', 'Dbm', 'Enumerated', 'Lane', 'Media', 'Readings', 'Health', 'Status', 'Monitoring', 'Firmware'] as $class) {
    if (!class_exists('Openxcvr\\Unified\\Generated\\' . $class)) { throw new RuntimeException($class); }
}
for ($i = 0; $i < 2; ++$i) {
    try { Xcvr::openPath($stem); throw new RuntimeException('Unexpected open success.'); }
    catch (LibraryNotFoundError $e) {
        if (!str_contains($e->getMessage(), 'cargo build -p openxcvr-unified --release') || !str_contains($e->getMessage(), 'OPENXCVR_UNIFIED_LIBRARY') || !str_contains($e->getMessage(), 'FFI must be enabled')) { throw $e; }
        if (($argv[1] ?? '') === 'symbol' && !str_contains($e->getMessage(), "Failed resolving C function 'openxcvr_unified_")) { throw $e; }
        if ($i === 0) { $first = $e; putenv('OPENXCVR_UNIFIED_LIBRARY=/another/library.so'); }
        elseif ($first !== $e) { throw new RuntimeException('Loader failure is not sticky.'); }
    }
}
echo "Legacy decoder works; generated classes autoload; unified failure actionable and sticky.\n";
