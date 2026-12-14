package openxcvr

import (
	"os"
	"path/filepath"
	"testing"
)

func TestSff8636ExtSpecCompliance(t *testing.T) {
	repoRoot := filepath.Join("..", "..")
	fixtureDir := filepath.Join(repoRoot, "tests", "fixtures", "sff-8636")
	lowerBytes, err := os.ReadFile(filepath.Join(fixtureDir, "finisar-ftl410qe3c-40g-sr4.lower.bin"))
	if err != nil {
		t.Fatalf("failed to read lower fixture: %v", err)
	}
	page00hBytes, err := os.ReadFile(filepath.Join(fixtureDir, "finisar-ftl410qe3c-40g-sr4.page-00h.bin"))
	if err != nil {
		t.Fatalf("failed to read page00h fixture: %v", err)
	}

	for _, tc := range []struct {
		code byte
		name string
		raw  string
	}{
		{0x03, "base_100g_lr4_or_25g_lr", "0x03"},
		{0xFE, "unknown", "0xFE"},
	} {
		t.Run(tc.raw, func(t *testing.T) {
			// Page-00h byte 64 is memory offset 192 (ExtSpecCompliance).
			mutatedPage00h := append([]byte(nil), page00hBytes...)
			mutatedPage00h[64] = tc.code
			res, err := DecodeSff8636UnionView(Sff8636Pages{
				Lower:   lowerBytes,
				Page00h: mutatedPage00h,
			})
			if err != nil {
				t.Fatalf("DecodeSff8636UnionView failed: %v", err)
			}

			compliance, ok := res["compliance"].(map[string]interface{})
			if !ok {
				t.Fatalf("compliance missing or not a map: %v", res["compliance"])
			}
			extSpec, ok := compliance["ext_spec_byte_192"].(map[string]interface{})
			if !ok {
				t.Fatalf("compliance.ext_spec_byte_192 missing or not a map: %v", compliance["ext_spec_byte_192"])
			}
			if name, _ := extSpec["name"].(string); name != tc.name {
				t.Errorf("compliance.ext_spec_byte_192.name = %q, want %q", name, tc.name)
			}
			if raw, _ := extSpec["raw"].(string); raw != tc.raw {
				t.Errorf("compliance.ext_spec_byte_192.raw = %q, want %q", raw, tc.raw)
			}
		})
	}
}
