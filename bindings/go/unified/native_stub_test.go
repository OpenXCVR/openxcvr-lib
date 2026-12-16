//go:build !cgo || (!linux && !darwin)

package unified

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestStubOpens(t *testing.T) {
	// The stub reports the build/platform restriction, not a file load error.
	path := filepath.Join(t.TempDir(), "openxcvr_unified.dll")
	if err := os.WriteFile(path, []byte("not a DLL"), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("OPENXCVR_UNIFIED_LIBRARY", path)
	for _, open := range []func() (*Xcvr, error){
		func() (*Xcvr, error) { return OpenPath("missing") },
		func() (*Xcvr, error) { return OpenBytes(nil) },
		func() (*Xcvr, error) { return OpenPages(nil) },
		func() (*Xcvr, error) { return OpenTransport(nil) },
	} {
		x, err := open()
		var e *LibraryNotFoundError
		if x != nil || !errors.As(err, &e) || e.Path != "" {
			t.Fatalf("expected unsupported backend without a library lookup, got %v %v", x, err)
		}
		for _, s := range []string{"cgo on Linux or macOS", "cargo build -p openxcvr-unified --release", "OPENXCVR_UNIFIED_LIBRARY", "-DOPENXCVR_C_RICH=ON"} {
			if !strings.Contains(err.Error(), s) {
				t.Fatalf("missing %s: %v", s, err)
			}
		}
	}
	// The all-build typed surface and canonical serializer also remain usable.
	b, err := CanonicalJSON(Standard{Family: "cmis", ReportedRevision: 0x53, DecodedRevision: "5.3"})
	if err != nil || !strings.Contains(string(b), `"family":"cmis"`) {
		t.Fatalf("%s %v", b, err)
	}
}
