package openxcvr

import (
	"encoding/binary"
	"math"
	"slices"
	"testing"

	"github.com/OpenXCVR/openxcvr-lib/bindings/go/generated"
)

func TestPage14hUint64Counters(t *testing.T) {
	buf := make([]byte, 128)
	errors := []uint64{0, 1<<53 + 1, 1 << 63, math.MaxUint64}
	totals := []uint64{0x0102030405060708, 1 << 53, 1<<63 + 1, math.MaxUint64 - 1}
	for lane := range errors {
		binary.LittleEndian.PutUint64(buf[64+lane*16:], errors[lane])
		binary.LittleEndian.PutUint64(buf[72+lane*16:], totals[lane])
	}
	got, err := generated.DecodeCmisPage14hDiagnosticsResults(buf)
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(got.HostSideErrorCountLane14, errors) || !slices.Equal(got.HostSideTotalBitsCountLane14, totals) {
		t.Fatalf("decoded errors %v and totals %v; want %v and %v", got.HostSideErrorCountLane14, got.HostSideTotalBitsCountLane14, errors, totals)
	}
}
