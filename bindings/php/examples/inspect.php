<?php
declare(strict_types=1);

/**
 * Print one capture's identity and the concepts that module supports.
 *
 * The only argument is a capture path or stem. Open is strict. Identity is the
 * public area JSON (absent members stay absent). Supported names come from one
 * capabilities() call.
 *
 * From the repository, after the native library and Composer autoload exist:
 *
 *   cargo build -p openxcvr-unified --release
 *   composer install --no-interaction --no-progress --working-dir=bindings/php
 *   OPENXCVR_UNIFIED_LIBRARY=target/release/libopenxcvr_unified.so \
 *     php -d ffi.enable=true bindings/php/examples/inspect.php <capture-path-or-stem>
 */

require dirname(__DIR__) . '/vendor/autoload.php';

use Openxcvr\Unified\CanonicalJson;
use Openxcvr\Unified\Xcvr;

if ($argc !== 2) {
    fwrite(STDERR, "usage: inspect.php <capture-path>\n");
    exit(2);
}

$status = 0;
$module = null;
try {
    $module = Xcvr::openPath($argv[1]);
    $identity = json_decode(
        CanonicalJson::encode($module->identity()),
        false,
        512,
        JSON_THROW_ON_ERROR
    );
    $supported = [];
    foreach ($module->capabilities()->capabilities as $capability) {
        if ($capability->supported) {
            $supported[] = $capability->concept;
        }
    }
    echo json_encode(
        ['identity' => $identity, 'supported' => $supported],
        JSON_THROW_ON_ERROR | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES
    ), "\n";
} catch (Throwable $error) {
    fwrite(STDERR, $error->getMessage() . "\n");
    $status = 1;
} finally {
    if ($module !== null) {
        $module->close();
    }
}
exit($status);
