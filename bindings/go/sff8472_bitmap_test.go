package openxcvr

import (
	"bytes"
	"testing"

	"github.com/OpenXCVR/openxcvr-lib/bindings/go/generated"
)

func TestSff8472WideBitmaps(t *testing.T) {
	buf := make([]byte, 256)
	copy(buf[60:68], []byte{0x01, 0x02, 0x83, 0x04, 0x05, 0x06, 0xAA, 0xBB})
	copy(buf[71:75], []byte{0x80, 0x00, 0x00, 0x01})
	page, err := generated.DecodePageA2hDiagnosticsBase(buf)
	if err != nil {
		t.Fatal(err)
	}
	if got := page.SignalIntegrityControlAdvertisement; got != 0x010283040506 {
		t.Errorf("signal_integrity_control_advertisement = %#x, want 0x010283040506", got)
	}
	if got := page.EnhancedControlRegisters; got != 0x80000001 {
		t.Errorf("enhanced_control_registers = %#x, want 0x80000001", got)
	}
}

func TestCmisU32BeHighBit(t *testing.T) {
	buf := make([]byte, 128)
	generated.SetCmisLowerMemoryPasswordEntryArea(buf, 0x80000001)
	if got := buf[122:126]; !bytes.Equal(got, []byte{0x80, 0x00, 0x00, 0x01}) {
		t.Fatalf("password_entry_area bytes = %x, want 80000001", got)
	}
	page, err := generated.DecodeCmisLowerMemory(buf)
	if err != nil {
		t.Fatal(err)
	}
	if got := page.PasswordEntryArea; got != 0x80000001 {
		t.Errorf("password_entry_area = %#x, want 0x80000001", got)
	}
}
