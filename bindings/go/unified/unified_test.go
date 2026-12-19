//go:build cgo && (linux || darwin)

package unified

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"
)

var root = filepath.Clean("../../..")
var stems = []string{"sff-8472/finisar-ftlx8571d3bcl-mup0wb0", "sff-8636/finisar-ftlc9551repm-100g-sr4", "cmis/fboss-cmis-5-3-osfp-800g-zr"}

func TestMain(m *testing.M) {
	if os.Getenv("UNIFIED_LOAD_CHILD") == "" {
		path := os.Getenv("OPENXCVR_UNIFIED_LIBRARY")
		if path == "" {
			target := os.Getenv("CARGO_TARGET_DIR")
			if target == "" {
				target = filepath.Join(root, "target")
			}
			path = filepath.Join(target, "release", nativeLibraryName())
		}
		if _, e := os.Stat(path); e != nil {
			fmt.Fprintln(os.Stderr, "Build the required library: cargo build -p openxcvr-unified --release; set OPENXCVR_UNIFIED_LIBRARY:", e)
			os.Exit(1)
		}
		path, _ = filepath.Abs(path)
		os.Setenv("OPENXCVR_UNIFIED_LIBRARY", path)
	}
	os.Exit(m.Run())
}
func readFile(t *testing.T, path string) []byte {
	t.Helper()
	b, e := os.ReadFile(path)
	if e != nil {
		t.Fatal(e)
	}
	return b
}
func image(t *testing.T, stem string) []byte {
	path := filepath.Join(root, "tests/fixtures", stem)
	if strings.HasPrefix(stem, "sff-8472/") {
		return readFile(t, path+".a0h.bin")
	}
	return append(readFile(t, path+".lower.bin"), readFile(t, path+".page-00h.bin")...)
}
func requireKind(t *testing.T, err error, kind string) *Error {
	t.Helper()
	var e *Error
	if !errors.As(err, &e) || e.Kind != kind {
		t.Fatalf("expected %s, got %v", kind, err)
	}
	return e
}
func requireNoError(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}
func TestNativeDiscovery(t *testing.T) {
	if expected := os.Getenv("UNIFIED_LOAD_CHILD"); expected != "" {
		open := func() (*Xcvr, error) { return OpenPath(os.Getenv("UNIFIED_LOAD_CAPTURE")) }
		if expected == "success" {
			x, err := open()
			requireNoError(t, err)
			defer x.Close()
			id, err := x.Identity()
			requireNoError(t, err)
			if id.VendorName == nil || *id.VendorName != "FINISAR CORP." {
				t.Fatalf("unexpected identity: %+v", id)
			}
			return
		}
		_, first := open()
		var e *LibraryNotFoundError
		if !errors.As(first, &e) {
			t.Fatalf("expected LibraryNotFoundError, got %v", first)
		}
		for _, s := range []string{"cargo build -p openxcvr-unified --release", "OPENXCVR_UNIFIED_LIBRARY", "-DOPENXCVR_C_UNIFIED=ON", os.Getenv("OPENXCVR_UNIFIED_LIBRARY"), expected} {
			if !strings.Contains(e.Error(), s) {
				t.Fatalf("missing %q in %s", s, e)
			}
		}
		t.Setenv("OPENXCVR_UNIFIED_LIBRARY", os.Getenv("UNIFIED_LOAD_VALID"))
		x, err := open()
		requireNoError(t, err)
		defer x.Close()
		id, err := x.Identity()
		requireNoError(t, err)
		if id.VendorName == nil || *id.VendorName != "FINISAR CORP." {
			t.Fatalf("unexpected retry identity: %+v", id)
		}
		return
	}

	library := os.Getenv("OPENXCVR_UNIFIED_LIBRARY") // validated by TestMain
	capture, err := filepath.Abs(filepath.Join(root, "tests/fixtures", stems[0]))
	requireNoError(t, err)
	exe, err := os.Executable()
	requireNoError(t, err)
	binary := readFile(t, exe)
	name := nativeLibraryName()
	cases := []string{"installed", "explicit", "invalid", "empty", "missing-symbol", "loader", "missing", "cwd"}
	if runtime.GOOS == "darwin" {
		cases = append(cases, "dyld-redirect")
	}
	for _, test := range cases {
		t.Run(test, func(t *testing.T) {
			dir := t.TempDir()
			cwd, bin := filepath.Join(dir, "cwd"), filepath.Join(dir, "bin")
			requireNoError(t, os.Mkdir(cwd, 0700))
			requireNoError(t, os.Mkdir(bin, 0700))
			child := filepath.Join(bin, "unified.test")
			requireNoError(t, os.WriteFile(child, binary, 0700))
			stage := func(dir string) {
				t.Helper()
				requireNoError(t, os.MkdirAll(dir, 0700))
				requireNoError(t, os.Symlink(library, filepath.Join(dir, name)))
			}
			if test == "installed" || test == "invalid" || test == "empty" || test == "missing-symbol" {
				stage(filepath.Join(dir, "lib"))
			}
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			cmd := exec.CommandContext(ctx, child, "-test.run=^TestNativeDiscovery$")
			cmd.Dir = cwd
			for _, kv := range os.Environ() {
				key, _, _ := strings.Cut(kv, "=")
				switch key {
				case "OPENXCVR_UNIFIED_LIBRARY", "LD_LIBRARY_PATH", "LD_PRELOAD", "LD_AUDIT", "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH", "DYLD_INSERT_LIBRARIES", "DYLD_IMAGE_SUFFIX":
					continue
				}
				cmd.Env = append(cmd.Env, kv)
			}
			expected := "success"
			switch test {
			case "explicit":
				cmd.Env = append(cmd.Env, "OPENXCVR_UNIFIED_LIBRARY="+library)
			case "invalid":
				cmd.Env = append(cmd.Env, "OPENXCVR_UNIFIED_LIBRARY="+filepath.Join(dir, "absent", name))
				expected = name
			case "empty":
				cmd.Env = append(cmd.Env, "OPENXCVR_UNIFIED_LIBRARY=")
				expected = "empty value"
			case "missing-symbol":
				// A real but incomplete shared library must not publish a partial table.
				src := filepath.Join(dir, "empty.c")
				requireNoError(t, os.WriteFile(src, []byte("int unrelated(void){return 0;}\n"), 0600))
				lib := filepath.Join(dir, "incomplete-"+name)
				flag := "-shared"
				if runtime.GOOS == "darwin" {
					flag = "-dynamiclib"
				}
				if out, err := exec.CommandContext(ctx, "cc", flag, "-fPIC", src, "-o", lib).CombinedOutput(); err != nil {
					t.Fatalf("cc: %v: %s", err, out)
				}
				cmd.Env = append(cmd.Env, "OPENXCVR_UNIFIED_LIBRARY="+lib)
				expected = "missing symbol openxcvr_unified_open_path"
			case "loader":
				loader := filepath.Join(dir, "loader")
				stage(loader)
				key := "LD_LIBRARY_PATH"
				if runtime.GOOS == "darwin" {
					key = "DYLD_LIBRARY_PATH"
				}
				cmd.Env = append(cmd.Env, key+"="+loader)
			case "dyld-redirect":
				stage(filepath.Join(dir, "loader"))
				bad := filepath.Join(dir, name)
				requireNoError(t, os.WriteFile(bad, []byte("not a shared library"), 0600))
				cmd.Env = append(cmd.Env, "OPENXCVR_UNIFIED_LIBRARY="+bad, "DYLD_LIBRARY_PATH="+filepath.Join(dir, "loader"))
				expected = "dyld mapped a different library"
			case "cwd":
				stage(cwd)
				expected = name
			case "missing":
				expected = name
			}
			cmd.Env = append(cmd.Env, "UNIFIED_LOAD_CHILD="+expected, "UNIFIED_LOAD_CAPTURE="+capture, "UNIFIED_LOAD_VALID="+library)
			if out, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("%v: %s", err, out)
			}
		})
	}
}
func TestFamilyGoldensAndRoundTrip(t *testing.T) {
	revisions := []uint8{3, 7, 0x53}
	decoded := []string{"10.2", "2.5", "5.3"}
	for index, stem := range stems {
		for _, source := range []string{"path", "bytes"} {
			t.Run(stem+"/"+source, func(t *testing.T) {
				var x *Xcvr
				var err error
				if source == "path" {
					x, err = OpenPath(filepath.Join(root, "tests/fixtures", stem))
				} else {
					x, err = OpenBytes(image(t, stem))
				}
				requireNoError(t, err)
				defer x.Close()
				var golden struct {
					Identity map[string]json.RawMessage `json:"identity"`
					Module   struct {
						Identifier struct {
							Name string `json:"name"`
						} `json:"identifier"`
					} `json:"module"`
				}
				requireNoError(t, json.Unmarshal(readFile(t, filepath.Join(root, "tests/golden", stem+".json")), &golden))
				gold := func(key string) string {
					var s string
					requireNoError(t, json.Unmarshal(golden.Identity[key], &s))
					return s
				}
				s, err := x.Standard()
				requireNoError(t, err)
				want := Standard{Family: strings.Split(stem, "/")[0], ReportedRevision: revisions[index], DecodedRevision: decoded[index]}
				if *s != want {
					t.Fatalf("standard %#v != %#v", s, want)
				}
				id, err := x.Identity()
				requireNoError(t, err)
				if id.Standard != *s {
					t.Fatal("provenance mismatch")
				}
				for key, value := range map[string]*string{"vendor_name": id.VendorName, "vendor_oui": id.VendorOui, "vendor_pn": id.PartNumber, "vendor_sn": id.SerialNumber} {
					if value == nil || *value != gold(key) {
						t.Errorf("%s = %v, want %s", key, value, gold(key))
					}
				}
				rev := "A"
				if _, ok := golden.Identity["vendor_rev"]; ok {
					rev = gold("vendor_rev")
				}
				if id.HardwareRevision == nil || *id.HardwareRevision != rev {
					t.Fatal("hardware revision")
				}
				name := golden.Module.Identifier.Name
				if id.FormFactor == nil || id.FormFactor.Name != name || id.FormFactor.Unified == nil || *id.FormFactor.Unified != name {
					t.Fatalf("form factor: %#v", id.FormFactor)
				}
				date := gold("date_code")
				var y, m, d uint64
				_, err = fmt.Sscanf(date[:6], "%2d%2d%2d", &y, &m, &d)
				requireNoError(t, err)
				if id.DateCode == nil || id.DateCode.Year == nil || *id.DateCode.Year != 2000+y || id.DateCode.Month == nil || *id.DateCode.Month != m || id.DateCode.Day == nil || *id.DateCode.Day != d || id.DateCode.Lot != nil || id.Clei != nil {
					t.Fatalf("date/absence: %#v", id.DateCode)
				}
				value, err := x.Get("vendor_name")
				requireNoError(t, err)
				if value.Value != gold("vendor_name") {
					t.Fatalf("Get: %#v", value)
				}
				cap, err := x.Supports("vendor_name")
				requireNoError(t, err)
				if cap.Concept != "vendor_name" || !cap.Supported || cap.Reason != nil {
					t.Fatalf("Supports: %#v", cap)
				}
				caps, err := x.Capabilities()
				requireNoError(t, err)
				if len(caps.Capabilities) != len(ConceptCodes) {
					t.Fatal("incomplete capabilities")
				}
				for _, tc := range []struct {
					value any
					call  string
					code  int32
				}{{id, "read_identity", 0}, {caps, "list_capabilities", 0}, {s, "get_standard", 0}, {value, "get_value", ConceptCodes["vendor_name"]}} {
					raw, err := x.raw(tc.call, tc.code)
					requireNoError(t, err)
					encoded, err := CanonicalJSON(tc.value)
					requireNoError(t, err)
					if !bytes.Equal(raw, encoded) {
						t.Fatalf("%s round trip:\n%s\n%s", tc.call, raw, encoded)
					}
					dst := reflect.New(reflect.TypeOf(tc.value).Elem())
					requireNoError(t, decodeJSON(raw, dst.Interface()))
					if !reflect.DeepEqual(tc.value, dst.Interface()) {
						t.Fatal("typed round trip")
					}
				}
				_, err = x.Get("unknown")
				requireKind(t, err, "invalid_request")
				_, err = x.Supports("unknown")
				requireKind(t, err, "invalid_request")
				requireNoError(t, x.Close())
				requireNoError(t, x.Close())
				_, err = x.Standard()
				requireKind(t, err, "invalid_request")
			})
		}
	}
}
func TestNamedDateCode(t *testing.T) {
	for _, tc := range []struct {
		name             string
		partial, assumed bool
	}{{"full", false, false}, {"partial", true, false}, {"assumed", false, true}} {
		t.Run(tc.name, func(t *testing.T) {
			data := image(t, stems[2])
			year, month, day := uint64(2025), uint64(3), uint64(31)
			want := Value{
				Concept:  "date_code",
				Standard: Standard{Family: "cmis", ReportedRevision: 0x53, DecodedRevision: "5.3"},
				Value:    DateCode{Year: &year, Month: &month, Day: &day},
			}
			var options []Option
			if tc.partial {
				data = data[:187] // halfway through day; lot is not supplied
				want.Value = DateCode{Year: &year, Month: &month}
			}
			if tc.assumed {
				data[1] = 0x5f
				options = append(options, AssumeNearestRevision())
				want.Standard = Standard{Family: "cmis", ReportedRevision: 0x5f, DecodedRevision: "5.4", Assumed: true}
			}
			x, err := OpenBytes(data, options...)
			requireNoError(t, err)
			defer x.Close()
			got, err := x.Get("date_code")
			requireNoError(t, err)
			if !reflect.DeepEqual(*got, want) {
				t.Fatalf("Get: %#v != %#v", *got, want)
			}
			raw, err := x.raw("get_value", ConceptCodes["date_code"])
			requireNoError(t, err)
			encoded, err := CanonicalJSON(got)
			requireNoError(t, err)
			if !bytes.Equal(raw, encoded) {
				t.Fatalf("record round trip:\n%s\n%s", raw, encoded)
			}
		})
	}
	data := image(t, stems[2])
	data[182] = 'X'
	x, err := OpenBytes(data)
	requireNoError(t, err)
	defer x.Close()
	_, err = x.Get("date_code")
	e := requireKind(t, err, "invalid_data")
	if e.Subject == nil || *e.Subject != "date_code.year" {
		t.Fatalf("wrong error subject: %v", e)
	}
}

func TestStrictDecoding(t *testing.T) {
	x, err := OpenBytes(image(t, stems[0]))
	requireNoError(t, err)
	defer x.Close()
	raw, err := x.raw("read_identity", 0)
	requireNoError(t, err)
	for _, bad := range []string{
		strings.Replace(string(raw), `"vendor_name":`, `"Vendor_name":`, 1),
		strings.Replace(string(raw), `"vendor_name":"FINISAR CORP."`, `"vendor_name":null`, 1),
		strings.Replace(string(raw), `"vendor_name":"FINISAR CORP."`, `"vendor_name":123`, 1),
		strings.Replace(string(raw), `"values":{`, `"values":{"extra":1,`, 1),
		strings.Replace(string(raw), `"assumed":false`, `"Assumed":false`, 1),
		strings.Replace(string(raw), `"year":2016`, `"year":true`, 1),
		strings.Replace(string(raw), `"unified":"sfp_sff8472"`, `"unified":"unknown"`, 1),
		strings.Replace(string(raw), `"family":"sff-8472"`, `"family":null`, 1),
		strings.Replace(string(raw), `"values":{`, `"values":{"vendor_name":"duplicate",`, 1),
	} {
		if bad == string(raw) {
			t.Fatalf("mutation did not apply: %s", bad)
		}
		var id Identity
		if decodeJSON([]byte(bad), &id) == nil {
			t.Fatalf("accepted %s", bad)
		}
	}
	for _, bad := range []string{`"\ud800"`, `"\udc00"`, `"\ud800x"`, string([]byte{'"', 0xff, '"'})} {
		var s string
		if decodeJSON([]byte(bad), &s) == nil {
			t.Fatalf("accepted %q", bad)
		}
	}
	var s string
	requireNoError(t, decodeJSON([]byte(`"\ud83d\ude00"`), &s))
	if s != "😀" {
		t.Fatal(s)
	}
}

type fixtureTransport struct {
	data   []byte
	action func() error
	writes int
}

func (t *fixtureTransport) Read(addr, page, bank, offset uint8, buf []byte) error {
	if t.action != nil {
		if e := t.action(); e != nil {
			return e
		}
	}
	if page != 0 || bank != 0 {
		return fmt.Errorf("unexpected page/bank")
	}
	if int(offset)+len(buf) > len(t.data) {
		return fmt.Errorf("short read")
	}
	copy(buf, t.data[int(offset):int(offset)+len(buf)])
	return nil
}
func (t *fixtureTransport) Write(addr, page, bank, offset uint8, buf []byte) error {
	t.writes++
	return errors.New("write must never run")
}
func TestTransportIdentity(t *testing.T) {
	for _, stem := range stems {
		tr := &fixtureTransport{data: image(t, stem)}
		x, err := OpenTransport(tr)
		requireNoError(t, err)
		expected, err := OpenBytes(tr.data)
		requireNoError(t, err)
		actual, err := x.Identity()
		requireNoError(t, err)
		want, err := expected.Identity()
		requireNoError(t, err)
		if !reflect.DeepEqual(actual, want) {
			t.Fatal("transport differs")
		}
		if tr.writes != 0 {
			t.Fatal("read invoked write")
		}
		requireNoError(t, x.Close())
		requireNoError(t, expected.Close())
	}
}
func TestTransportFailureAndPanic(t *testing.T) {
	sentinel := &transportSentinel{"Go read sentinel"}
	before := liveCallbackHandles.Load()
	for _, action := range []func() error{func() error { return sentinel }, func() error { panic("Go panic sentinel") }} {
		tr := &fixtureTransport{data: image(t, stems[0]), action: action}
		for i := 0; i < 32; i++ {
			_, err := OpenTransport(tr)
			e := requireKind(t, err, "transport")
			if !errors.Is(e, sentinel) && !strings.Contains(e.Error(), "Go panic sentinel") {
				t.Fatalf("lost error: %v", e)
			}
			if errors.Is(e, sentinel) {
				var original *transportSentinel
				if !errors.As(e, &original) || original != sentinel {
					t.Fatal("errors.As lost transport cause")
				}
			}
		}
		if liveCallbackHandles.Load() != before {
			t.Fatal("failed open leaked cgo.Handle")
		}
		tr.action = nil
		x, err := OpenTransport(tr)
		requireNoError(t, err)
		tr.action = action
		_, err = x.Identity()
		requireKind(t, err, "transport")
		if !errors.Is(err, sentinel) && !strings.Contains(err.Error(), "Go panic sentinel") {
			t.Fatalf("lost callback error %v", err)
		}
		tr.action = nil
		_, err = x.Identity()
		requireNoError(t, err)
		requireNoError(t, x.Close())
		requireNoError(t, x.Close())
		if liveCallbackHandles.Load() != before {
			t.Fatal("close leaked cgo.Handle")
		}
	}
}
func TestReentryAndOverlap(t *testing.T) {
	tr := &fixtureTransport{data: image(t, stems[0])}
	x, err := OpenTransport(tr)
	requireNoError(t, err)
	defer x.Close()
	tr.action = func() error {
		_, err := x.Standard()
		requireKind(t, err, "invalid_request")
		requireKind(t, x.Close(), "invalid_request")
		return nil
	}
	done := make(chan error, 1)
	go func() { _, e := x.Identity(); done <- e }()
	select {
	case e := <-done:
		requireNoError(t, e)
	case <-time.After(5 * time.Second):
		t.Fatal("callback reentry deadlocked")
	}
	started, release := make(chan struct{}), make(chan struct{})
	first := true
	tr.action = func() error {
		if first {
			first = false
			close(started)
			<-release
		}
		return nil
	}
	go func() { _, e := x.Identity(); done <- e }()
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		t.Fatal("no callback")
	}
	busy := make(chan error, 2)
	go func() { _, e := x.Get("vendor_name"); busy <- e }()
	go func() { busy <- x.Close() }()
	for i := 0; i < 2; i++ {
		select {
		case e := <-busy:
			requireKind(t, e, "invalid_request")
		case <-time.After(time.Second):
			close(release)
			t.Fatal("overlapping call waited")
		}
	}
	close(release)
	requireNoError(t, <-done)
	tr.action = nil
}

func TestCanonicalNumbers(t *testing.T) {
	vectors := []struct {
		n float64
		s string
	}{
		{0, "0"}, {math.Copysign(0, -1), "0"}, {1, "1"}, {-1, "-1"}, {0.1, "0.1"}, {1e21, "1e+21"}, {1e20, "100000000000000000000"}, {1e-6, "0.000001"}, {1e-7, "1e-7"},
		{123456789012345680000, "123456789012345680000"}, {5e-324, "5e-324"}, {1.7976931348623157e308, "1.7976931348623157e+308"}, {0.000001234, "0.000001234"}, {1.5e-10, "1.5e-10"}, {math.Float64frombits(0x41b3de4355555555), "333333333.3333333"},
		{1e30, "1e+30"}, {4.5, "4.5"}, {2e-3, "0.002"}, {1e-27, "1e-27"}, {9007199254740992, "9007199254740992"}, {-9007199254740992, "-9007199254740992"}, {295147905179352830000, "295147905179352830000"},
		{9.999999999999997e22, "9.999999999999997e+22"}, {1e23, "1e+23"}, {1.0000000000000001e23, "1.0000000000000001e+23"}, {999999999999999700000, "999999999999999700000"}, {999999999999999900000, "999999999999999900000"},
		{9.999999999999997e-7, "9.999999999999997e-7"}, {0.000001, "0.000001"}, {333333333.3333332, "333333333.3333332"}, {333333333.33333325, "333333333.33333325"}, {333333333.3333334, "333333333.3333334"}, {333333333.33333343, "333333333.33333343"}, {-0.0000033333333333333333, "-0.0000033333333333333333"}, {math.Float64frombits(0x43143ff3c1cb0959), "1424953923781206.2"},
	}
	for _, v := range vectors {
		b, e := CanonicalJSON(v.n)
		requireNoError(t, e)
		if string(b) != v.s {
			t.Errorf("%.17g => %s, want %s", v.n, b, v.s)
		}
	}
	for _, n := range []float64{math.NaN(), math.Inf(1), math.Inf(-1)} {
		if _, e := CanonicalJSON(n); e == nil {
			t.Fatal("non-finite accepted")
		}
	}
	for _, tc := range []struct {
		n uint64
		s string
	}{{1 << 53, "9007199254740992"}, {1<<53 + 2, "9007199254740994"}, {1 << 63, "9223372036854776000"}, {18446744073709549568, "18446744073709550000"}} {
		b, e := CanonicalJSON(tc.n)
		requireNoError(t, e)
		if string(b) != tc.s {
			t.Fatalf("count %d => %s", tc.n, b)
		}
		var n uint64
		requireNoError(t, decodeJSON(b, &n))
		if n != tc.n {
			t.Fatalf("count %d != %d", n, tc.n)
		}
	}
	for _, s := range []string{"-1", "1.0", "1e3", "true", "9007199254740993", "18446744073709551615"} {
		var n uint64
		if decodeJSON([]byte(s), &n) == nil {
			t.Fatalf("invalid count %s", s)
		}
	}
	if _, e := CanonicalJSON(uint64(1<<53 + 1)); e == nil {
		t.Fatal("inexact count encoded")
	}
}
func TestCanonicalStringsAndKinds(t *testing.T) {
	text := "\"\\\b\t\n\f\r\x00\x0f\x1f\x7f/€😀\u2028\u2029"
	b, e := CanonicalJSON(text)
	requireNoError(t, e)
	want := "\"\\\"\\\\\\b\\t\\n\\f\\r\\u0000\\u000f\\u001f\x7f/€😀\u2028\u2029\""
	if string(b) != want {
		t.Fatalf("%q != %q", b, want)
	}
	b, e = CanonicalJSON(map[string]any{"דּ": 1, "😀": 2, "a": 3})
	requireNoError(t, e)
	if string(b) != `{"a":3,"😀":2,"דּ":1}` {
		t.Fatal(string(b))
	}
	for _, v := range []any{string([]byte{0xff}), map[int]string{1: "x"}, map[string]any{string([]byte{0xff}): 1}} {
		if _, e := CanonicalJSON(v); e == nil {
			t.Fatalf("accepted %v", v)
		}
	}
	for _, input := range []string{`{"no_power":true}`, `{"dbm":0}`, `{"dbm":-2.5}`} {
		var d Dbm
		requireNoError(t, decodeJSON([]byte(input), &d))
		b, e := CanonicalJSON(d)
		requireNoError(t, e)
		if string(b) != input {
			t.Fatal(string(b))
		}
	}
	for _, input := range []string{`{"no_power":false}`, `{"dbm":null}`, `{"dbm":0,"extra":1}`} {
		var d Dbm
		if decodeJSON([]byte(input), &d) == nil {
			t.Fatal(input)
		}
	}
	var lanes []Lane[float64]
	requireNoError(t, decodeJSON([]byte(`[{"lane":2,"value":1}]`), &lanes))
	b, e = CanonicalJSON(lanes)
	requireNoError(t, e)
	if string(b) != `[{"lane":2,"value":1}]` {
		t.Fatal(string(b))
	}
	var list []string
	requireNoError(t, decodeJSON([]byte(`[]`), &list))
	if list == nil {
		t.Fatal("present-empty collapsed")
	}
}

func TestOptionsAndNativeErrors(t *testing.T) {
	data := image(t, stems[1])
	data[1] = 0xff
	_, err := OpenBytes(data)
	requireKind(t, err, "unknown_revision")
	x, err := OpenBytes(data, AssumeNearestRevision())
	requireNoError(t, err)
	defer x.Close()
	s, err := x.Standard()
	requireNoError(t, err)
	if !s.Assumed || s.ReportedRevision != 255 || s.Family != "sff-8636" {
		t.Fatalf("option not applied: %#v", s)
	}
	_, err = OpenPath("NUL\x00path")
	requireKind(t, err, "invalid_request")
	_, err = OpenPath(filepath.Join(t.TempDir(), "missing"))
	requireKind(t, err, "invalid_request")
	_, err = OpenBytes([]byte{0xff, 0})
	requireKind(t, err, "unknown_identifier")
	for _, v := range []any{nil, []any{true, false, nil, uint64(12)}} {
		b, e := CanonicalJSON(v)
		requireNoError(t, e)
		if string(b) != "null" && string(b) != "[true,false,null,12]" {
			t.Fatal(string(b))
		}
	}
	var enum Enumerated
	requireNoError(t, decodeJSON([]byte(`{"name":"known","unified":"sfp_sff8472"}`), &enum))
	requireNoError(t, decodeJSON([]byte(`{"name":"unknown","unified":null}`), &enum))
	if enum.Unified != nil {
		t.Fatal("stale optional value")
	}
}

type transportSentinel struct{ message string }

func (e *transportSentinel) Error() string { return e.message }

// A read-only transport deliberately lacks Write; this exercises the NULL
// write callback path, independently of fixtureTransport's optional Write.
type readOnlyTransport struct{ data []byte }

func (r readOnlyTransport) Read(a, p, b, o uint8, buf []byte) error {
	return (&fixtureTransport{data: r.data}).Read(a, p, b, o, buf)
}
func TestReadOnlyTransport(t *testing.T) {
	before := liveCallbackHandles.Load()
	x, e := OpenTransport(readOnlyTransport{image(t, stems[0])})
	requireNoError(t, e)
	_, e = x.Identity()
	requireNoError(t, e)
	requireNoError(t, x.Close())
	if liveCallbackHandles.Load() != before {
		t.Fatal("read-only close leaked handle")
	}
}

func TestErrorJSON(t *testing.T) {
	cause := errors.New("private cause")
	e := &Error{Kind: "transport", Message: "message\ntext", cause: cause}
	b, err := CanonicalJSON(e)
	requireNoError(t, err)
	if string(b) != `{"kind":"transport","message":"message\ntext"}` {
		t.Fatalf("error JSON %s", b)
	}
	var restored Error
	requireNoError(t, decodeJSON(b, &restored))
	if restored.Kind != e.Kind || restored.Message != e.Message || restored.cause != nil {
		t.Fatal("error shape changed")
	}
}

func TestEnumerationConstraintThroughLanes(t *testing.T) {
	// Exercise future per-lane enumerations with today's generated descriptor,
	// without introducing a concept or duplicating an enumeration's vocabulary.
	enumeration := conceptEnums["form_factor"]
	known := enumValues[enumeration][0]
	values := []any{map[string]any{"lane": json.Number("1"), "value": map[string]any{"name": "family name", "unified": known}}}
	var lanes []Lane[Enumerated]
	requireNoError(t, decodeNode(values, reflect.ValueOf(&lanes).Elem(), enumeration))
	values[0].(map[string]any)["value"].(map[string]any)["unified"] = "not_a_unified_value"
	if decodeNode(values, reflect.ValueOf(&lanes).Elem(), enumeration) == nil {
		t.Fatal("lane lost enumeration constraint")
	}
	var nested []Lane[[]Enumerated]
	values[0].(map[string]any)["value"] = []any{map[string]any{"name": "x", "unified": known}}
	requireNoError(t, decodeNode(values, reflect.ValueOf(&nested).Elem(), enumeration))
	values[0].(map[string]any)["value"].([]any)[0].(map[string]any)["unified"] = "not_a_unified_value"
	if decodeNode(values, reflect.ValueOf(&nested).Elem(), enumeration) == nil {
		t.Fatal("lane list lost enumeration constraint")
	}
}
