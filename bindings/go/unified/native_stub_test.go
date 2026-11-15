//go:build !cgo || (!linux && !darwin)

package unified

import (
	"errors"
	"strings"
	"testing"
)

func TestStubOpens(t *testing.T) {
	for _, open := range []func() (*Xcvr, error){func() (*Xcvr, error) { return OpenPath("missing") }, func() (*Xcvr, error) { return OpenBytes(nil) }, func() (*Xcvr, error) { return OpenTransport(nil) }} {
		x, err := open()
		var e *LibraryNotFoundError
		if x != nil || !errors.As(err, &e) {
			t.Fatalf("%v %v", x, err)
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
