//go:build cgo && (linux || darwin)

package unified

// Golden parity against the Rust core's canonical-JSON corpus under
// tests/golden/unified (written by tools/regen-unified-goldens.sh, never
// edited). Each case opens the same capture through this wrapper and compares
// the canonical serialization of typed identity, media and health — or of the typed open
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
	"strings"
	"testing"
)

var parityFamilies = []string{"cmis", "sff-8636", "sff-8472"}

func parityCaptureSuffix(family string) string {
	if family == "sff-8472" {
		return ".a0h.bin"
	}
	return ".lower.bin"
}

func parityRevisionByte(t *testing.T, family, stem string) byte {
	t.Helper()
	path := filepath.Join(root, "tests/fixtures", family, stem)
	name := parityCaptureSuffix(family)
	at := 1
	if family == "sff-8472" {
		at = 94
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

func parityStems(t *testing.T, family string) []string {
	t.Helper()
	entries, err := os.ReadDir(filepath.Join(root, "tests/fixtures", family))
	requireNoError(t, err)
	var stems []string
	suffix := parityCaptureSuffix(family)
	for _, entry := range entries {
		if stem, ok := strings.CutSuffix(entry.Name(), suffix); ok {
			stems = append(stems, stem)
		}
	}
	if len(stems) == 0 {
		t.Fatalf("%s: no parity fixtures", family)
	}
	return stems
}

func requireParityGolden(t *testing.T, path string, typed any) {
	t.Helper()
	golden := readFile(t, path)
	encoded, err := CanonicalJSON(typed)
	requireNoError(t, err)
	if !bytes.Equal(golden, encoded) {
		t.Fatalf("%s:\nwant %s\n got %s", path, golden, encoded)
	}
}

func requireNoParityGolden(t *testing.T, path string) {
	t.Helper()
	if _, err := os.Lstat(path); !os.IsNotExist(err) {
		t.Fatalf("%s: expected no golden, stat returned %v", path, err)
	}
}

func requireQueryGolden(t *testing.T, path string, value any, err error) {
	t.Helper()
	if err != nil {
		e, ok := err.(*Error)
		if !ok || (e.Kind != "unsupported" && e.Kind != "not_supplied" && e.Kind != "state_changing_read" && e.Kind != "invalid_data") {
			t.Fatalf("%s: unexpected error %v", path, err)
		}
		value = e
	}
	requireParityGolden(t, path, value)
}

func TestUnifiedGoldenParity(t *testing.T) {
	opened, rejected := 0, 0
	for _, family := range parityFamilies {
		for _, stem := range parityStems(t, family) {
			t.Run(family+"/"+stem, func(t *testing.T) {
				prefix := filepath.Join(root, "tests/golden/unified", family, stem)
				x, err := parityOpen(t, family, stem)
				if err != nil {
					requireParityGolden(t, prefix+".open-error.json", requireKind(t, err, "unknown_revision"))
					requireNoParityGolden(t, prefix+".identity.json")
					requireNoParityGolden(t, prefix+".media.json")
					requireNoParityGolden(t, prefix+".health.json")
					requireNoParityGolden(t, prefix+".status.json")
					requireNoParityGolden(t, prefix+".latched_flags.json")
					requireNoParityGolden(t, prefix+".summary.json")
					requireNoParityGolden(t, prefix+".monitoring.json")
					requireNoParityGolden(t, prefix+".firmware.json")
					rejected++
					return
				}
				t.Cleanup(func() { requireNoError(t, x.Close()) })
				requireNoParityGolden(t, prefix+".open-error.json")
				id, err := x.Identity()
				requireNoError(t, err)
				requireParityGolden(t, prefix+".identity.json", id)
				media, err := x.Media()
				requireNoError(t, err)
				requireParityGolden(t, prefix+".media.json", media)
				health, err := x.Health()
				if err != nil {
					requireParityGolden(t, prefix+".health.json", requireKind(t, err, "unsupported"))
				} else {
					requireParityGolden(t, prefix+".health.json", health)
				}
				status, err := x.Status()
				requireQueryGolden(t, prefix+".status.json", status, err)
				latched, err := x.LatchedFlags()
				requireQueryGolden(t, prefix+".latched_flags.json", latched, err)
				monitoring, err := x.Vdm()
				requireQueryGolden(t, prefix+".monitoring.json", monitoring, err)
				firmware, err := x.Firmware()
				requireQueryGolden(t, prefix+".firmware.json", firmware, err)
				summary, err := x.Summary()
				requireQueryGolden(t, prefix+".summary.json", summary, err)
				opened++
			})
		}
	}
	t.Logf("unified parity: %d identity results, %d media results, %d health outcomes, %d summary outcomes, %d refused opens", opened, opened, opened, opened, rejected)
}

func TestUnifiedAdvertisedMaxPower(t *testing.T) {
	h, err := parityOpen(t, "cmis", "fboss-cmis-4-0-osfp-2x400g-dr4")
	requireNoError(t, err)
	defer h.Close()
	named, err := h.Get("max_power_w")
	requireNoError(t, err)
	media, err := h.Media()
	requireNoError(t, err)
	if named.Value != float64(17) || media.MaxPowerW == nil || *media.MaxPowerW != 17 {
		t.Fatalf("CMIS 4.0: named %v, media %+v; want 17 W", named.Value, media)
	}
	q, err := parityOpen(t, "sff-8636", "synthetic-sff8636-rev2-12")
	requireNoError(t, err)
	defer q.Close()
	media, err = q.Media()
	requireNoError(t, err)
	if media.MaxPowerW != nil {
		t.Fatalf("SFF-8636 2.12: expected no power report, got %v W", *media.MaxPowerW)
	}
	_, err = q.Get("max_power_w")
	requireKind(t, err, "not_supplied")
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
	if _, e := CanonicalJSON(uint64(1)<<53 + 1); e == nil {
		t.Fatal("inexact count encoded")
	}
}

func TestUnifiedSfpReachesInTypedMedia(t *testing.T) {
	// Independent Rev 12.4 §§6.1–6.6 witnesses, not generated fixture goldens.
	for _, tc := range []struct {
		cable byte
		want  string
	}{
		{0, `{"om1":90,"om2":130,"om3":1340,"om4":440,"smf":26000}`},
		{4, `{"cable_additional":60,"cable_supported":44,"om1":90,"om2":130}`},
		{8, `{"cable_actual":44,"cable_additional":60,"om1":90,"om2":130}`},
	} {
		a0 := make([]byte, 128)
		a0[0], a0[1], a0[2], a0[6], a0[8] = 3, 4, 7, 1, tc.cable
		if tc.cable != 0 {
			a0[2], a0[6] = 0x21, 0
		}
		copy(a0[14:20], []byte{26, 255, 13, 9, 44, 0x86})
		for _, b := range a0[:63] {
			a0[63] += b
		}
		a0[94], a0[95] = 9, 9
		h, err := OpenBytes(a0)
		requireNoError(t, err)
		t.Cleanup(func() { requireNoError(t, h.Close()) })
		media, err := h.Media()
		requireNoError(t, err)
		if media.Standard.DecodedRevision != "12.4" || media.Reach == nil {
			t.Fatalf("cable %#x: no typed 12.4 reach in %+v", tc.cable, media)
		}
		got, err := CanonicalJSON(media.Reach)
		requireNoError(t, err)
		if string(got) != tc.want {
			t.Fatalf("cable %#x: got %s, want %s", tc.cable, got, tc.want)
		}
	}
}

func TestUnifiedClassicApplicationListFromRealCmis4(t *testing.T) {
	h, err := parityOpen(t, "cmis", "fboss-cmis-4-0-osfp-2x400g-dr4")
	requireNoError(t, err)
	defer h.Close()
	named, err := h.Get("applications")
	requireNoError(t, err)
	media, err := h.Media()
	requireNoError(t, err)
	apps, ok := named.Value.([]Applications)
	if !ok || named.Standard.ReportedRevision != 0x40 {
		t.Fatalf("want CMIS 4.0 application records, got %T with %+v", named.Value, named.Standard)
	}
	want := [][4]uint64{{0x50, 0x1c, 4, 4}, {0x4c, 0x14, 1, 1}, {0x52, 0x56, 8, 8}}
	for _, list := range [][]Applications{apps, media.Applications} {
		if len(list) != len(want) {
			t.Fatalf("want 3 applications, got %d", len(list))
		}
		for i, app := range list {
			for j, code := range []*uint64{app.HostInterfaceCode, app.MediaInterfaceCode, app.HostLaneCount, app.MediaLaneCount} {
				if code == nil || *code != want[i][j] {
					t.Fatalf("unexpected slot %d: %+v", i+1, app)
				}
			}
		}
	}
}

func TestHealthNamedLaneRecordAndMember(t *testing.T) {
	x, err := parityOpen(t, "cmis", "fboss-cmis-5-3-osfp-800g-zr")
	requireNoError(t, err)
	defer x.Close()
	h, err := x.Health()
	requireNoError(t, err)
	named, err := x.Get("rx_power_dbm_health")
	requireNoError(t, err)
	lanes := named.Value.([]Lane[RxPowerDbmHealth])
	bound, err := x.Get("rx_power_dbm_health.high_alarm")
	requireNoError(t, err)
	thresholds := bound.Value.([]Lane[Dbm])
	if len(lanes) != 1 || len(thresholds) != 1 || len(h.RxPowerDbmHealth) != 1 ||
		thresholds[0].Lane != lanes[0].Lane || *thresholds[0].Value.Dbm != *h.RxPowerDbmHealth[0].Value.HighAlarm.Dbm {
		t.Fatal("named lane health shapes disagree with the typed area")
	}
	_, err = x.Get("tec_current_ma_health")
	requireKind(t, err, "unsupported")
}
