package unified

import (
	"encoding/hex"
	"fmt"
	"reflect"
	"strings"

	"github.com/OpenXCVR/openxcvr-lib/bindings/go"
)

// HexBytes is a wire byte slice encoded as lowercase hex in canonical JSON.
type HexBytes []byte

func (b *HexBytes) decodeUnifiedLeaf(obj any) error {
	s, ok := obj.(string)
	if !ok || s != strings.ToLower(s) {
		return fmt.Errorf("expected lowercase hex")
	}
	data, err := hex.DecodeString(s)
	*b = data
	return err
}
func (b HexBytes) plainUnifiedLeaf() (any, error) { return hex.EncodeToString(b), nil }

// FieldValue's Value is a float64, uint64, string, or HexBytes according to Kind.
type FieldValue struct {
	Kind  string
	Value any
}

func (v *FieldValue) decodeUnifiedLeaf(obj any) error {
	m, ok := obj.(map[string]any)
	if !ok || len(m) != 2 {
		return fmt.Errorf("expected field value")
	}
	kind, _ := m["kind"].(string)
	var target any
	switch kind {
	case "scaled":
		target = new(float64)
	case "raw":
		target = new(uint64)
	case "text":
		target = new(string)
	case "bytes":
		target = new(HexBytes)
	default:
		return fmt.Errorf("unknown field value kind")
	}
	dst := reflect.ValueOf(target).Elem()
	if err := decodeNode(m["value"], dst, ""); err != nil {
		return err
	}
	v.Kind, v.Value = kind, dst.Interface()
	return nil
}
func (v FieldValue) plainUnifiedLeaf() (any, error) {
	value, err := plainResult(reflect.ValueOf(v.Value))
	return map[string]any{"kind": v.Kind, "value": value}, err
}

type FieldLocation struct {
	PageID    string `json:"page_id"`
	Page      string `json:"page"`
	Bank      uint8  `json:"bank"`
	Offset    uint8  `json:"offset"`
	Len       uint16 `json:"len"`
	BitOffset uint8  `json:"bit_offset"`
	BitWidth  uint16 `json:"bit_width"`
}
type FieldReading struct {
	Standard Standard      `json:"standard"`
	Name     string        `json:"name"`
	Lane     *uint16       `json:"lane" nullable:"true"`
	Value    FieldValue    `json:"value"`
	Unit     *string       `json:"unit" nullable:"true"`
	Location FieldLocation `json:"location"`
	Raw      HexBytes      `json:"raw"`
}
type WriteOnlyBits struct {
	Offset uint8 `json:"offset"`
	Mask   uint8 `json:"mask"`
}
type RawPage struct {
	Standard  Standard        `json:"standard"`
	Bank      uint8           `json:"bank"`
	Page      string          `json:"page"`
	Offset    uint8           `json:"offset"`
	Bytes     HexBytes        `json:"bytes"`
	WriteOnly []WriteOnlyBits `json:"write_only"`
	Effects   []string        `json:"effects"`
}
type PageWindow struct {
	Bank uint8  `json:"bank"`
	Page string `json:"page"`
}
type LeftOutPage struct {
	Bank       uint8    `json:"bank"`
	Page       string   `json:"page"`
	Effects    []string `json:"effects"`
	UseInstead *string  `json:"use_instead" nullable:"true"`
}
type UnresolvedPage struct {
	Bank   uint8  `json:"bank"`
	Page   string `json:"page"`
	Reason string `json:"reason"`
}
type PageSet struct {
	Standard   Standard         `json:"standard"`
	Pages      []RawPage        `json:"pages"`
	LeftOut    []LeftOutPage    `json:"left_out"`
	Absent     []PageWindow     `json:"absent"`
	Unresolved []UnresolvedPage `json:"unresolved"`
}

// The existing family decoders consume bank zero. All acquired catalog windows
// (including other banks and pages not supported by those decoders) remain in Pages.
func (p *PageSet) decoderPages(family, allowed string) (map[string][]byte, error) {
	if p.Standard.Family != family {
		return nil, invalid("Page set uses a different family")
	}
	pages := map[string][]byte{}
	for _, page := range p.Pages {
		label := strings.TrimPrefix(page.Page, "page-")
		if page.Bank == 0 && strings.Contains(allowed, " "+label+" ") {
			pages[label] = page.Bytes
		}
	}
	return pages, nil
}
func (p *PageSet) CmisPages() (openxcvr.Pages, error) {
	pages, err := p.decoderPages("cmis", " lower 00h 01h 11h 20h 21h 22h 23h 24h 25h 26h 27h 28h 29h 2ah 2bh 2ch 2dh 2fh ")
	if err != nil {
		return openxcvr.Pages{}, err
	}
	return openxcvr.CmisPagesFromCanonical(pages)
}
func (p *PageSet) Sff8636Pages() (openxcvr.Sff8636Pages, error) {
	pages, err := p.decoderPages("sff-8636", " lower 00h 03h ")
	if err != nil {
		return openxcvr.Sff8636Pages{}, err
	}
	return openxcvr.Sff8636PagesFromCanonical(pages)
}
func (p *PageSet) Sff8472Pages() (openxcvr.Sff8472Pages, error) {
	pages, err := p.decoderPages("sff-8472", " a0h a2h ")
	if err != nil {
		return openxcvr.Sff8472Pages{}, err
	}
	return openxcvr.Sff8472PagesFromCanonical(pages)
}

func (x *Xcvr) field(call, name string, lane *uint16) (*FieldReading, error) {
	args := queryArgs{text: name}
	if lane != nil {
		if *lane == 0 {
			return nil, invalid("Lane is one-based")
		}
		args.lane = *lane
	}
	var result FieldReading
	if err := x.call(call, 0, &result, args); err != nil {
		return nil, err
	}
	return &result, nil
}
func (x *Xcvr) Field(name string, lane *uint16) (*FieldReading, error) {
	return x.field("read_field", name, lane)
}
func (x *Xcvr) FieldClearing(name string, lane *uint16) (*FieldReading, error) {
	return x.field("read_field_clearing", name, lane)
}
func (x *Xcvr) rawPage(call string, bank uint8, page string) (*RawPage, error) {
	var result RawPage
	if err := x.call(call, 0, &result, queryArgs{text: page, bank: bank}); err != nil {
		return nil, err
	}
	return &result, nil
}
func (x *Xcvr) RawPage(bank uint8, page string) (*RawPage, error) {
	return x.rawPage("read_raw_page", bank, page)
}
func (x *Xcvr) RawPageClearing(bank uint8, page string) (*RawPage, error) {
	return x.rawPage("read_raw_page_clearing", bank, page)
}
func (x *Xcvr) family(call string) (*PageSet, error) {
	var result PageSet
	if err := x.call(call, 0, &result); err != nil {
		return nil, err
	}
	return &result, nil
}
func (x *Xcvr) Family() (*PageSet, error)         { return x.family("read_family") }
func (x *Xcvr) FamilyClearing() (*PageSet, error) { return x.family("read_family_clearing") }
