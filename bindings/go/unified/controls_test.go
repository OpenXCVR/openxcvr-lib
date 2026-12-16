//go:build cgo && (linux || darwin)

package unified

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

type controlModule struct {
	windows map[[3]uint8]map[uint8]byte
	writes  int
}

func (m *controlModule) Read(address, page, bank, offset uint8, out []byte) error {
	window := m.windows[[3]uint8{address, page, bank}]
	if window == nil {
		return fmt.Errorf("unexpected read: %02x/%02x/%d/%d", address, page, bank, offset)
	}
	for i := range out {
		out[i] = window[offset+uint8(i)]
	}
	return nil
}

func (m *controlModule) Write(_, _, _, _ uint8, _ []byte) error {
	m.writes++
	return errors.New("planning must not write")
}

func TestControlGoldens(t *testing.T) {
	for _, fixture := range []struct {
		family  string
		windows map[[3]uint8]map[uint8]byte
		correct [3][][]byte
	}{
		{"cmis", map[[3]uint8]map[uint8]byte{
			{0x50, 0, 0}: {0: 0x18, 1: 0x53, 3: 6, 26: 0x70},
			{0x50, 1, 0}: {142: 1, 155: 2}, {0x50, 0x10, 0}: {130: 5}, {0x50, 0x10, 1}: {130: 8},
		}, [3][][]byte{{{0xff}, {0xff}}, {{0x60}}, {{0x40}, {6}}}},
		{"sff-8636", map[[3]uint8]map[uint8]byte{{0x50, 0, 0}: {0: 0x11, 1: 0x0a, 86: 0xa5, 93: 3, 195: 0x10, 221: 1}},
			[3][][]byte{{{0xa7}}, {{1}}, {{0}}}},
		{"sff-8472", map[[3]uint8]map[uint8]byte{{0x50, 0, 0}: {0: 3}, {0xa0, 0, 0}: {92: 0x40, 93: 0x40, 94: 0x0a}, {0xa2, 0, 0}: {110: 0x98}},
			[3][][]byte{{{0xd8}}, nil, nil}},
	} {
		t.Run(fixture.family, func(t *testing.T) {
			module := &controlModule{windows: fixture.windows}
			h, err := OpenTransport(module)
			requireNoError(t, err)
			defer h.Close()
			var lane *uint16
			if fixture.family == "sff-8636" {
				two := uint16(2)
				lane = &two
			}
			for i, test := range []struct {
				name string
				call func() (*ControlPlan, error)
			}{
				{"tx_disable", func() (*ControlPlan, error) { return h.PlanTxDisable(lane, true) }},
				{"low_power", func() (*ControlPlan, error) { return h.PlanLowPower(false) }},
				{"reset", h.PlanReset},
			} {
				plan, err := test.call()
				correct := fixture.correct[i]
				var value any
				if correct == nil {
					requireKind(t, err, "unsupported")
					var e *Error
					if !errors.As(err, &e) {
						t.Fatal(err)
					}
					value = e
				} else {
					requireNoError(t, err)
					value = plan
					var unchanged [][]byte
					for _, c := range plan.Confirmations {
						b := make([]byte, c.Len)
						requireNoError(t, module.Read(c.SlaveAddr, c.Page, c.Bank, c.Offset, b))
						unchanged = append(unchanged, b)
					}
					check := func(readback [][]byte, want bool) {
						t.Helper()
						got, err := plan.Check(readback)
						requireNoError(t, err)
						if got != want {
							t.Fatalf("%s check %x = %t, want %t", test.name, readback, got, want)
						}
					}
					check(correct, true)
					check(unchanged, false)
					check(nil, false)
					check(append(correct, []byte{0}), false)
					check(append([][]byte{{correct[0][0], 0}}, correct[1:]...), false)
				}
				got, err := CanonicalJSON(value)
				requireNoError(t, err)
				want, err := os.ReadFile(filepath.Join(root, "tests/golden/unified", fixture.family, "control."+test.name+".json"))
				requireNoError(t, err)
				if !bytes.Equal(got, want) {
					t.Fatalf("%s: got %s, want %s", test.name, got, want)
				}
			}
			if fixture.family == "sff-8636" {
				one := uint16(1)
				plan, err := h.PlanTxDisable(&one, true)
				requireNoError(t, err)
				requireNoError(t, h.Close())
				ok, err := plan.Check([][]byte{{0xa5}})
				requireNoError(t, err)
				if ok {
					t.Fatal("already satisfied plan confirmed")
				}
			}
			if module.writes != 0 {
				t.Fatalf("planning called Write %d times", module.writes)
			}
		})
	}
}

func TestNativeControlRejectsNonBooleanOnByte(t *testing.T) {
	module := &controlModule{windows: map[[3]uint8]map[uint8]byte{
		{0x50, 0, 0}: {0: 0x11, 1: 0x0a, 86: 0xa5, 93: 3, 195: 0x10, 221: 1},
	}}
	h, err := OpenTransport(module)
	requireNoError(t, err)
	defer h.Close()
	nb, ok := h.native.(*nativeBackend)
	if !ok {
		t.Fatalf("expected *nativeBackend, got %T", h.native)
	}
	for _, badOn := range []uint8{2, 255} {
		err := nb.planControlRaw(200, 2, badOn)
		requireKind(t, err, "invalid_request")
		err = nb.beginControlRaw(200, 2, badOn)
		requireKind(t, err, "invalid_request")
	}
	if module.writes != 0 {
		t.Fatalf("invalid on byte called Write %d times", module.writes)
	}
}
