package openxcvr

import (
	"encoding/json"
	"fmt"
	"path/filepath"
	"strings"
	"testing"
)

// The fixture is produced exclusively by the Rust Rev constructors.
func rustFacadeAcceptance(t *testing.T) map[string][]bool {
	t.Helper()
	var table map[string][]bool
	if err := json.Unmarshal(readFile(t, filepath.Join("..", "..", "tests", "fixtures", "facade-revision-acceptance.json")), &table); err != nil {
		t.Fatal(err)
	}
	return table
}

func TestFacadeRevisionAcceptance(t *testing.T) {
	for family, decode := range map[string]func(byte) (map[string]interface{}, error){
		"cmis": func(rev byte) (map[string]interface{}, error) {
			lower := make([]byte, 128)
			lower[1] = rev
			return DecodeCmis(Pages{Lower: lower, Page00h: make([]byte, 128)})
		},
		"sff-8636": func(rev byte) (map[string]interface{}, error) {
			lower := make([]byte, 128)
			lower[1] = rev
			return DecodeSff8636(Sff8636Pages{Lower: lower, Page00h: make([]byte, 128)})
		},
		"sff-8472": func(rev byte) (map[string]interface{}, error) {
			a0h := make([]byte, 256)
			a0h[94] = rev
			return DecodeSff8472(Sff8472Pages{A0h: a0h, A2h: make([]byte, 256)})
		},
	} {
		t.Run(family, func(t *testing.T) {
			expected := rustFacadeAcceptance(t)[family]
			if len(expected) != 256 {
				t.Fatalf("Rust fixture has %d entries, want 256", len(expected))
			}
			for b, admit := range expected {
				result, err := decode(byte(b))
				if admit {
					if err != nil || result["decode_status"] != "ok" {
						t.Errorf("0x%02X: expected a successful decode, got status=%v error=%v", b, result["decode_status"], err)
					}
				} else if result != nil || err == nil || !strings.Contains(err.Error(), fmt.Sprintf("revision byte 0x%02X", b)) {
					t.Errorf("0x%02X: expected a revision error and no document, got status=%v error=%v", b, result["decode_status"], err)
				}
			}
		})
	}
}
