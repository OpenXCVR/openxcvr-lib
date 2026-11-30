//go:build cgo && (linux || darwin)

package unified

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"testing"

	"github.com/OpenXCVR/openxcvr-lib/bindings/go"
)

func TestUnderneathAndOpenOptions(t *testing.T) {
	stem := filepath.Join(root, "tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved")
	h, err := OpenPath(stem, AcknowledgeStartupInterrupt())
	requireNoError(t, err)
	defer h.Close()
	field, err := h.Field("cmis_revision", nil)
	requireNoError(t, err)
	if !bytes.Equal(field.Raw, []byte{0x53}) {
		t.Fatalf("raw revision: %x", field.Raw)
	}
	_, err = h.RawPage(0, "lower")
	requireKind(t, err, "state_changing_read")
	qsfp, err := OpenPath(filepath.Join(root, "tests/fixtures/sff-8636/synthetic-sff8636-rev2-12"))
	requireNoError(t, err)
	defer qsfp.Close()
	set, err := qsfp.FamilyClearing()
	requireNoError(t, err)
	pages, err := set.Sff8636Pages()
	requireNoError(t, err)
	_, err = openxcvr.DecodeSff8636(pages)
	requireNoError(t, err)
}

func TestNativeOptionsMarshalling(t *testing.T) {
	// nativeOptions is the marshalling helper openNative passes to every
	// native open, including the i2c, eeprom and kmod opens.
	def := nativeOptions(openOptions{})
	if def.size == 0 || bool(def.assume_nearest_revision) || bool(def.acknowledge_startup_interrupt) {
		t.Fatalf("default options: %+v", def)
	}
	ack := nativeOptions(openOptions{acknowledge: true})
	if !bool(ack.acknowledge_startup_interrupt) || bool(ack.assume_nearest_revision) {
		t.Fatalf("acknowledge options: %+v", ack)
	}
}

type recordingTransport struct {
	lower   []byte
	upper   map[uint8][]byte
	reads   [][2]int
	writes  int
	failAt8 bool
	failure error
}

func (t *recordingTransport) Read(addr, page, bank, offset uint8, buf []byte) error {
	t.reads = append(t.reads, [2]int{int(offset), len(buf)})
	if t.failAt8 && offset == 8 {
		return t.failure
	}
	if bank != 0 {
		// Banked pages outside the bank-0 fixture read as zeroed module memory.
		for i := range buf {
			buf[i] = 0
		}
		return nil
	}
	var data []byte
	var start int
	if offset < 128 {
		data, start = t.lower, int(offset)
	} else {
		pageData, ok := t.upper[page]
		if !ok {
			// Pages not captured in the fixture read as zeroed module memory.
			for i := range buf {
				buf[i] = 0
			}
			return nil
		}
		data, start = pageData, int(offset)-128
	}
	if start+len(buf) > len(data) {
		return fmt.Errorf("short read at offset %d", offset)
	}
	copy(buf, data[start:start+len(buf)])
	return nil
}
func (t *recordingTransport) Write(addr, page, bank, offset uint8, buf []byte) error {
	t.writes++
	return errors.New("write must never run")
}

func TestOpenTransportRecording(t *testing.T) {
	stem := filepath.Join(root, "tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved")
	rec := &recordingTransport{
		lower: readFile(t, stem+".lower.bin"),
		upper: map[uint8][]byte{
			0x00: readFile(t, stem+".page-00h.bin"),
			0x01: readFile(t, stem+".page-01h.bin"),
			0x02: readFile(t, stem+".page-02h.bin"),
			0x11: readFile(t, stem+".page-11h.bin"),
		},
		failure: errors.New("scripted read failure"),
	}
	h, err := OpenTransport(rec, AcknowledgeStartupInterrupt())
	requireNoError(t, err)
	defer h.Close()
	rec.reads = nil
	_, err = h.Field("module_state_changed_flag", nil)
	requireKind(t, err, "state_changing_read")
	if len(rec.reads) != 0 {
		t.Fatalf("refused Field performed reads %v", rec.reads)
	}
	rec.failAt8 = true
	_, err = h.FieldClearing("module_state_changed_flag", nil)
	if !errors.Is(err, rec.failure) {
		t.Fatalf("clearing failure lost its cause: %v", err)
	}
	if fmt.Sprint(rec.reads) != "[[1 1] [8 1]]" {
		t.Fatalf("clearing reads: %v", rec.reads)
	}
	rec.failAt8 = false
	rec.reads = nil
	field, err := h.Field("cmis_revision", nil)
	requireNoError(t, err)
	if !bytes.Equal(field.Raw, []byte{0x53}) {
		t.Fatalf("Field raw: %x", field.Raw)
	}
	clearing, err := h.FieldClearing("module_state_changed_flag", nil)
	requireNoError(t, err)
	if !bytes.Equal(clearing.Raw, rec.lower[8:9]) {
		t.Fatalf("FieldClearing raw: %x", clearing.Raw)
	}
	readsBefore := len(rec.reads)
	_, err = h.RawPage(0, "lower")
	requireKind(t, err, "state_changing_read")
	if len(rec.reads) != readsBefore {
		t.Fatalf("refused RawPage performed reads %v", rec.reads[readsBefore:])
	}
	rawPage, err := h.RawPageClearing(0, "lower")
	requireNoError(t, err)
	if !bytes.Equal(rawPage.Bytes, rec.lower) {
		t.Fatal("RawPageClearing bytes differ from lower")
	}
	family, err := h.Family()
	requireNoError(t, err)
	if family == nil {
		t.Fatal("Family returned no page set")
	}
	familyClearing, err := h.FamilyClearing()
	requireNoError(t, err)
	foundLower := false
	for _, page := range familyClearing.Pages {
		if page.Page == "lower" && bytes.Equal(page.Bytes, rec.lower) {
			foundLower = true
		}
	}
	if !foundLower {
		t.Fatalf("FamilyClearing pages: %+v", familyClearing.Pages)
	}
	if rec.writes != 0 {
		t.Fatalf("handle performed %d writes", rec.writes)
	}
}

func TestEEPROMTransportIsCallerDirected(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux EEPROM file transport")
	}
	path := filepath.Join(t.TempDir(), "eeprom")
	data := image(t, "sff-8472/synthetic-sff8472-rev12-5")
	requireNoError(t, os.WriteFile(path, append(data, make([]byte, 512-len(data))...), 0600))
	h, err := OpenEEPROM(path)
	requireNoError(t, err)
	defer h.Close()
	_, err = h.RawPage(0, "a0h")
	requireKind(t, err, "invalid_request")
	tr, err := OpenEEPROMTransport(path)
	requireNoError(t, err)
	defer tr.Close()
	var revision [1]byte
	requireNoError(t, tr.Read(0xa0, 0, 0, 94, revision[:]))
	if revision[0] != data[94] {
		t.Fatalf("revision: %x", revision)
	}
	requireNoError(t, tr.Write(0xa2, 0, 0, 42, []byte{0x12, 0x34}))
	if !bytes.Equal(readFile(t, path)[298:300], []byte{0x12, 0x34}) {
		t.Fatal("write did not reach file")
	}
}

func TestLowLevelCanonicalParity(t *testing.T) {
	for _, c := range []struct{ fixture, field, page string }{
		{"cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved", "module_state_changed_flag", "lower"},
		{"sff-8636/synthetic-sff8636-rev2-12", "data_not_ready", "lower"},
		{"sff-8472/synthetic-sff8472-rev12-5", "vendor_name", "a2h"},
	} {
		t.Run(c.fixture, func(t *testing.T) {
			h, err := OpenPath(filepath.Join(root, "tests/fixtures", c.fixture))
			requireNoError(t, err)
			defer h.Close()
			check := func(method string, value any, err error) {
				t.Helper()
				if err != nil {
					value = err
				}
				got, err := CanonicalJSON(value)
				requireNoError(t, err)
				if want := readFile(t, filepath.Join(root, "tests/golden/unified", c.fixture+"."+method+".json")); !bytes.Equal(got, want) {
					t.Fatalf("%s: got %s; want %s", method, got, want)
				}
			}
			f, err := h.Field(c.field, nil)
			check("field", f, err)
			f, err = h.FieldClearing(c.field, nil)
			check("field_clearing", f, err)
			p, err := h.RawPage(0, c.page)
			check("raw_page", p, err)
			p, err = h.RawPageClearing(0, c.page)
			check("raw_page_clearing", p, err)
			s, err := h.Family()
			check("family", s, err)
			s, err = h.FamilyClearing()
			check("family_clearing", s, err)
		})
	}
}

func TestOpenLabelledBytes(t *testing.T) {
	stem := filepath.Join(root, "tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved")
	lower := readFile(t, stem+".lower.bin")
	page00 := readFile(t, stem+".page-00h.bin")
	h, err := OpenPages(map[string][]byte{"lower": lower, "page-00h": page00}, AcknowledgeStartupInterrupt())
	requireNoError(t, err)
	defer h.Close()
	_, err = h.Identity()
	requireNoError(t, err)
	got, err := h.RawPageClearing(0, "lower")
	requireNoError(t, err)
	if !bytes.Equal(lower, got.Bytes) {
		t.Fatal("labelled page changed")
	}
}
