//go:build cgo && (linux || darwin)

package unified

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestABIVersionMismatch(t *testing.T) {
	if os.Getenv("UNIFIED_LOAD_CHILD") == "abi-version" {
		err := loadLibrary()
		var loadErr *LibraryNotFoundError
		if !errors.As(err, &loadErr) || !strings.Contains(loadErr.Detail, "ABI version mismatch: expected 1, got 2") {
			t.Fatalf("expected an ABI version mismatch, got %v", err)
		}
		return
	}

	// Use a separate process because the loader caches its first result.
	// The library is intentionally incomplete: reject its version before
	// checking the remaining symbols or calling any other function.
	dir := t.TempDir()
	src, lib := filepath.Join(dir, "abi.c"), filepath.Join(dir, "abi.so")
	requireNoError(t, os.WriteFile(src, []byte(`#include <stdint.h>
void openxcvr_unified_open_path(void) {}
uint32_t openxcvr_unified_abi_version(void) { return 2u; }
`), 0600))
	flag := "-shared"
	if runtime.GOOS == "darwin" {
		flag = "-dynamiclib"
	}
	if output, err := exec.Command("cc", flag, "-fPIC", src, "-o", lib).CombinedOutput(); err != nil {
		t.Fatalf("cc: %v: %s", err, output)
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestABIVersionMismatch$")
	cmd.Env = append(os.Environ(), "UNIFIED_LOAD_CHILD=abi-version", "OPENXCVR_UNIFIED_LIBRARY="+lib)
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("%v: %s", err, output)
	}
}
