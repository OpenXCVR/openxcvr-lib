//go:build cgo && (linux || darwin)

package unified

// Golden parity against the Rust core's canonical-JSON corpus under
// tests/golden/unified (written by tools/regen-unified-goldens.sh, never
// edited). Each case opens the same capture through this wrapper and compares
// the canonical serialization of the typed identity — or of the typed open
// error — byte for byte. No core JSON is passed through: a wrapper that drops,
// renames or reinterprets a member fails here.
//
// Corpus rule, shared with the Rust generator: every capture opens strictly,
// except an SFF capture whose compliance byte is 0x00 (unspecified), which
// opens only with AssumeNearestRevision; a refused strict open contributes its
// typed unknown_revision error instead of an area result.

import (
	"bytes"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"testing"
)

var parityFamilies = []string{"cmis", "sff-8636", "sff-8472"}

func parityRevisionByte(t *testing.T, family, stem string) byte {
	t.Helper()
	path := filepath.Join(root, "tests/fixtures", family, stem)
	name := ".lower.bin"
	at := 1
	if family == "sff-8472" {
		name, at = ".a0h.bin", 94
	}
	data := readFile(t, path+name)
	if len(data) <= at {
		t.Fatalf("%s: too short for a revision byte", path+name)
	}
	return data[at]
}

func parityOpen(t *testing.T, family, stem string) (*Xcvr, error) {
	t.Helper()
	var opts []Option
	if family != "cmis" && parityRevisionByte(t, family, stem) == 0 {
		opts = append(opts, AssumeNearestRevision())
	}
	return OpenPath(filepath.Join(root, "tests/fixtures", family, stem), opts...)
}

func parityCases(t *testing.T) []string {
	t.Helper()
	var cases []string
	for _, family := range parityFamilies {
		entries, e := os.ReadDir(filepath.Join(root, "tests/golden/unified", family))
		requireNoError(t, e)
		for _, entry := range entries {
			if strings.HasSuffix(entry.Name(), ".json") {
				cases = append(cases, family+"/"+entry.Name())
			}
		}
	}
	if len(cases) == 0 {
		t.Fatal("no unified goldens; run tools/regen-unified-goldens.sh")
	}
	sort.Strings(cases)
	return cases
}

func TestUnifiedGoldenParity(t *testing.T) {
	areas, rejected := 0, 0
	for _, caseName := range parityCases(t) {
		dir, file := filepath.Split(caseName)
		family := strings.TrimSuffix(dir, "/")
		golden := readFile(t, filepath.Join(root, "tests/golden/unified", caseName))
		stem := strings.TrimSuffix(strings.TrimSuffix(file, ".identity.json"), ".open-error.json")
		if strings.HasSuffix(file, ".open-error.json") {
			_, err := parityOpen(t, family, stem)
			e := requireKind(t, err, "unknown_revision")
			encoded, e2 := CanonicalJSON(e)
			requireNoError(t, e2)
			if !bytes.Equal(golden, encoded) {
				t.Errorf("%s:\n%s\n%s", caseName, golden, encoded)
			}
			rejected++
			continue
		}
		x, err := parityOpen(t, family, stem)
		requireNoError(t, err)
		id, err := x.Identity()
		requireNoError(t, err)
		encoded, err := CanonicalJSON(id)
		requireNoError(t, err)
		if !bytes.Equal(golden, encoded) {
			t.Errorf("%s:\n%s\n%s", caseName, golden, encoded)
		}
		requireNoError(t, x.Close())
		areas++
	}
	t.Logf("unified parity: %d area results, %d refused opens", areas, rejected)
}

func TestUnifiedGoldenCorpusCoversEveryCapture(t *testing.T) {
	// The corpus follows the fixtures; a capture with no golden is a
	// regeneration gap, not a silent skip.
	goldens := map[string]bool{}
	for _, caseName := range parityCases(t) {
		dir, file := filepath.Split(caseName)
		family := strings.TrimSuffix(dir, "/")
		stem := strings.TrimSuffix(strings.TrimSuffix(file, ".identity.json"), ".open-error.json")
		goldens[family+"/"+stem] = true
	}
	for _, family := range parityFamilies {
		entries, e := os.ReadDir(filepath.Join(root, "tests/fixtures", family))
		requireNoError(t, e)
		for _, entry := range entries {
			for _, suffix := range []string{".lower.bin", ".a0h.bin"} {
				if name := strings.TrimSuffix(entry.Name(), suffix); name != entry.Name() {
					if !goldens[family+"/"+name] {
						t.Errorf("%s/%s has no unified golden", family, name)
					}
				}
			}
		}
	}
}

func TestUnifiedCountAboveTwo53RecoversExactBinary64Integer(t *testing.T) {
	// The canonical spelling 1152921504606847000 denotes 2**60 on the wire,
	// and re-encoding keeps the wire spelling.
	wire := `{"concept":"date_code.year","standard":{"assumed":false,"decoded_revision":"5.3","family":"cmis","reported_revision":83},"value":1152921504606847000}`
	var value Value
	requireNoError(t, decodeJSON([]byte(wire), &value))
	n, ok := value.Value.(uint64)
	if !ok || n != uint64(1)<<60 {
		t.Fatalf("typed count %T %v, want uint64 %d", value.Value, value.Value, uint64(1)<<60)
	}
	encoded, e := CanonicalJSON(&value)
	requireNoError(t, e)
	if string(encoded) != wire {
		t.Fatalf("count re-encoded to %s", encoded)
	}
	for _, literal := range []string{"9007199254740993", "1152921504606846976"} {
		bad := strings.Replace(wire, "1152921504606847000", literal, 1)
		var n uint64
		if decodeJSON([]byte(bad), &n) == nil {
			t.Fatalf("non-canonical count %s accepted", literal)
		}
	}
	if _, e := CanonicalJSON(uint64(1)<<53+1); e == nil {
		t.Fatal("inexact count encoded")
	}
}
