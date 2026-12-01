package openxcvr

import (
	"fmt"
	"reflect"
	"testing"
)

// TestLegacyContract locks the post-0.3.0 Go facade: CMIS errors on a short
// lower page before any revision check, errors on every unsupported revision
// byte with no document, and still admits 0x50. SFF-8472 A0h and A2h each
// reject 0–127 bytes; 128–255 bytes match an explicit 256-byte zero-pad;
// 256 and longer inputs decode unchanged.
func TestLegacyContract(t *testing.T) {
	t.Run("cmis", testLegacyCmis)
	t.Run("sff8472", testLegacySff8472)
}

func testLegacyCmis(t *testing.T) {
	for _, n := range []int{0, 1, 127} {
		lower := make([]byte, n)
		if n > 1 {
			// Unsupported revision must not be consulted before the floor.
			lower[1] = 0xAA
		}
		result, err := DecodeCmis(Pages{Lower: lower, Page00h: make([]byte, 128)})
		want := fmt.Sprintf("lower page too short: %d bytes", n)
		if result != nil || err == nil || err.Error() != want {
			t.Errorf("lower %d: got result=%v err=%v, want nil, %q", n, result, err, want)
		}
	}

	for _, rev := range []byte{0x05, 0xAA, 0xFE, 0x55} {
		lower := make([]byte, 128)
		lower[1] = rev
		result, err := DecodeCmis(Pages{Lower: lower, Page00h: make([]byte, 128)})
		want := fmt.Sprintf("unsupported CMIS revision byte 0x%02X", rev)
		if result != nil || err == nil || err.Error() != want {
			t.Errorf("revision 0x%02X: got result=%v err=%v, want nil, %q", rev, result, err, want)
		}
	}

	lower := make([]byte, 128)
	lower[1] = 0x50
	result, err := DecodeCmis(Pages{Lower: lower, Page00h: make([]byte, 128)})
	if err != nil {
		t.Fatalf("admitted 0x50: %v", err)
	}
	if result["decode_status"] != "ok" {
		t.Fatalf("admitted 0x50 decode_status = %#v", result["decode_status"])
	}
	module, ok := result["module"].(map[string]interface{})
	if !ok || module["cmis_revision"] != "5.0" {
		t.Fatalf("admitted 0x50 module = %#v", result["module"])
	}
}

func testLegacySff8472(t *testing.T) {
	decoders := []struct {
		name string
		fn   func(Sff8472Pages) (map[string]interface{}, error)
	}{
		{"DecodeSff8472", DecodeSff8472},
		{"DecodeSff8472UnionView", DecodeSff8472UnionView},
	}
	fullA0 := legacyA0(256, 0x11)
	fullA2 := legacyPattern(256, 0x51)

	for _, dec := range decoders {
		t.Run(dec.name, func(t *testing.T) {
			for _, n := range []int{0, 1, 127} {
				shortA0 := legacyA0(n, 0x11)
				if n > 94 {
					shortA0[94] = 0xFE
				}
				result, err := dec.fn(Sff8472Pages{A0h: shortA0, A2h: fullA2})
				want := fmt.Sprintf("a0h must be at least 128 bytes, got %d", n)
				if result != nil || err == nil || err.Error() != want {
					t.Errorf("a0h %d: got result=%v err=%v, want nil, %q", n, result, err, want)
				}

				shortA2 := legacyPattern(n, 0x51)
				result, err = dec.fn(Sff8472Pages{A0h: fullA0, A2h: shortA2})
				want = fmt.Sprintf("a2h must be at least 128 bytes, got %d", n)
				if result != nil || err == nil || err.Error() != want {
					t.Errorf("a2h %d: got result=%v err=%v, want nil, %q", n, result, err, want)
				}
			}

			for _, n := range []int{128, 255} {
				shortA0 := legacyA0(n, 0x21)
				paddedA0 := legacyZeroPad256(shortA0)
				got, err := dec.fn(Sff8472Pages{A0h: shortA0, A2h: fullA2})
				if err != nil {
					t.Fatalf("a0h %d: %v", n, err)
				}
				want, err := dec.fn(Sff8472Pages{A0h: paddedA0, A2h: fullA2})
				if err != nil {
					t.Fatalf("a0h %d padded: %v", n, err)
				}
				if !reflect.DeepEqual(got, want) {
					t.Errorf("a0h %d decode != explicit 256-byte zero-pad", n)
				}

				shortA2 := legacyPattern(n, 0x61)
				paddedA2 := legacyZeroPad256(shortA2)
				got, err = dec.fn(Sff8472Pages{A0h: fullA0, A2h: shortA2})
				if err != nil {
					t.Fatalf("a2h %d: %v", n, err)
				}
				want, err = dec.fn(Sff8472Pages{A0h: fullA0, A2h: paddedA2})
				if err != nil {
					t.Fatalf("a2h %d padded: %v", n, err)
				}
				if !reflect.DeepEqual(got, want) {
					t.Errorf("a2h %d decode != explicit 256-byte zero-pad", n)
				}
			}

			both, err := dec.fn(Sff8472Pages{A0h: fullA0, A2h: fullA2})
			if err != nil {
				t.Fatalf("256: %v", err)
			}
			if both["decode_status"] != "ok" {
				t.Fatalf("256 decode_status = %#v", both["decode_status"])
			}

			longA0 := append(append([]byte{}, fullA0...), bytesOf(44, 0x5A)...)
			longA2 := append(append([]byte{}, fullA2...), bytesOf(44, 0xA5)...)
			if len(longA0) != 300 || len(longA2) != 300 {
				t.Fatalf("control lengths a0h=%d a2h=%d", len(longA0), len(longA2))
			}
			gotA0, err := dec.fn(Sff8472Pages{A0h: longA0, A2h: fullA2})
			if err != nil {
				t.Fatalf("a0h 300: %v", err)
			}
			if !reflect.DeepEqual(gotA0, both) {
				t.Error("a0h 300 changed the 256-byte decode")
			}
			gotA2, err := dec.fn(Sff8472Pages{A0h: fullA0, A2h: longA2})
			if err != nil {
				t.Fatalf("a2h 300: %v", err)
			}
			if !reflect.DeepEqual(gotA2, both) {
				t.Error("a2h 300 changed the 256-byte decode")
			}
		})
	}
}

// legacyA0 is a patterned A0h with an admitted compliance byte at offset 94
// when the buffer is long enough to hold it.
func legacyA0(length int, seed byte) []byte {
	buf := legacyPattern(length, seed)
	if length > 94 {
		buf[94] = 0x01
	}
	return buf
}

// legacyPattern fills length bytes so a short page is not an all-zero image.
// 0x20 is remapped: the facade slices a space-trimmed date code.
func legacyPattern(length int, seed byte) []byte {
	buf := make([]byte, length)
	for i := range buf {
		v := byte(int(seed) + i*17)
		if v == ' ' {
			v = 'A'
		}
		buf[i] = v
	}
	return buf
}

// legacyZeroPad256 is the explicit 256-byte image: the supplied prefix, then zeros.
func legacyZeroPad256(src []byte) []byte {
	out := make([]byte, 256)
	copy(out, src)
	return out
}

func bytesOf(n int, b byte) []byte {
	buf := make([]byte, n)
	for i := range buf {
		buf[i] = b
	}
	return buf
}
