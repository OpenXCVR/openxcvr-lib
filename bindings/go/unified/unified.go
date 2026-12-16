// Package unified provides the optional native unified API. Native loading is
// deferred until the first open and its success or failure is process-sticky:
// changing OPENXCVR_UNIFIED_LIBRARY after that requires a new process. If unset,
// the first open checks ../lib relative to the executable, then the OS loader.
//
// An Xcvr is not for concurrent use. Every operation (including Close) fails
// immediately with invalid_request on overlap or callback re-entry; it never
// waits for another operation. For parallelism open one Xcvr per goroutine.
// Close every successfully opened Xcvr to release native and callback resources.
package unified

import (
	"fmt"
	"math"
	"reflect"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"sync"
	"unicode/utf16"
	"unicode/utf8"
)

type Error struct {
	Kind    string  `json:"kind"`
	Subject *string `json:"subject,omitempty"`
	Message string  `json:"message"`
	cause   error
}

func (e *Error) Error() string      { return e.Kind + ": " + e.Message }
func (e *Error) Unwrap() error      { return e.cause }
func invalid(message string) *Error { return &Error{Kind: "invalid_request", Message: message} }

// LibraryNotFoundError means the optional native backend could not be loaded.
type LibraryNotFoundError struct{ Path, Detail string }

func (e *LibraryNotFoundError) Error() string {
	return fmt.Sprintf("Cannot load openxcvr_unified (%q): %s. For cgo on Linux or macOS, run cargo build -p openxcvr-unified --release, then point OPENXCVR_UNIFIED_LIBRARY at the shared library in target/release; or install with -DOPENXCVR_C_UNIFIED=ON (-DOPENXCVR_C_RICH=ON also installs it on Linux).", e.Path, e.Detail)
}

type Option func(*openOptions)
type openOptions struct{ assume, acknowledge bool }

func AssumeNearestRevision() Option       { return func(o *openOptions) { o.assume = true } }
func AcknowledgeStartupInterrupt() Option { return func(o *openOptions) { o.acknowledge = true } }

// Transport must fill the whole buffer on success. Buffers are borrowed only
// during the callback and must not be retained. Optional Write has the same
// arguments and an error result; it must treat data as read-only. Read
// operations never invoke Write.
type Transport interface {
	Read(slaveAddr, page, bank, offset uint8, buf []byte) error
}
type writableTransport interface {
	Write(slaveAddr, page, bank, offset uint8, data []byte) error
}
type openInput struct {
	path      string
	number    uint32
	bytes     []byte
	pages     map[string][]byte
	transport Transport
}
type queryArgs struct {
	text string
	lane uint16
	bank uint8
}
type backend interface {
	beginProcedure(string, []byte, uint8, []uint16) (procedureBackend, error)
	planControl(concept int32, lane uint16, on bool) (*ControlPlan, error)
	raw(string, int32, ...queryArgs) ([]byte, error)
	transfer(string, uint8, uint8, uint8, uint8, []byte) error
	close()
}
type Xcvr struct {
	mu     sync.Mutex
	native backend
}

func OpenPath(path string, opts ...Option) (*Xcvr, error) {
	return open("path", openInput{path: path}, opts)
}
func OpenBytes(data []byte, opts ...Option) (*Xcvr, error) {
	return open("bytes", openInput{bytes: data}, opts)
}

// OpenPages opens a map with capture labels (lower, page-XXh, a0h, a2h).
func OpenPages(pages map[string][]byte, opts ...Option) (*Xcvr, error) {
	return open("pages", openInput{pages: pages}, opts)
}
func OpenTransport(t Transport, opts ...Option) (*Xcvr, error) {
	return open("transport", openInput{transport: t}, opts)
}
func OpenEEPROM(path string, opts ...Option) (*Xcvr, error) {
	return open("eeprom", openInput{path: path}, opts)
}
func OpenI2C(bus uint32, opts ...Option) (*Xcvr, error) {
	return open("i2c", openInput{number: bus}, opts)
}
func OpenI2CPath(path string, opts ...Option) (*Xcvr, error) {
	return open("i2c_path", openInput{path: path}, opts)
}
func OpenKmod(port uint32, opts ...Option) (*Xcvr, error) {
	return open("kmod", openInput{number: port}, opts)
}

func open(source string, input openInput, opts []Option) (*Xcvr, error) {
	b, err := openBackend(source, input, opts)
	if err != nil {
		return nil, err
	}
	return &Xcvr{native: b}, nil
}
func openBackend(source string, input openInput, opts []Option) (backend, error) {
	if runtime.GOOS != "linux" && source != "path" && source != "bytes" && source != "pages" && source != "transport" {
		return nil, &Error{Kind: "unsupported", Message: "Live opens are Linux-only"}
	}
	o := openOptions{}
	for _, opt := range opts {
		if opt != nil {
			opt(&o)
		}
	}
	return openNative(source, input, o)
}

// LiveTransport owns a raw Linux transport, independently of any Xcvr. The
// caller alone invokes Write; no query uses it implicitly. Close it after use.
type LiveTransport struct {
	mu     sync.Mutex
	native backend
}

func openRawTransport(source string, input openInput, opts []Option) (*LiveTransport, error) {
	b, err := openBackend(source, input, opts)
	if err != nil {
		return nil, err
	}
	return &LiveTransport{native: b}, nil
}
func OpenEEPROMTransport(path string, opts ...Option) (*LiveTransport, error) {
	return openRawTransport("eeprom_transport", openInput{path: path}, opts)
}
func OpenI2CTransport(bus uint32, opts ...Option) (*LiveTransport, error) {
	return openRawTransport("i2c_transport", openInput{number: bus}, opts)
}
func OpenI2CPathTransport(path string, opts ...Option) (*LiveTransport, error) {
	return openRawTransport("i2c_path_transport", openInput{path: path}, opts)
}
func (t *LiveTransport) io(operation string, address, page, bank, offset uint8, data []byte) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.native == nil {
		return invalid("Transport is closed")
	}
	return t.native.transfer(operation, address, page, bank, offset, data)
}
func (t *LiveTransport) Read(address, page, bank, offset uint8, buf []byte) error {
	return t.io("read", address, page, bank, offset, buf)
}
func (t *LiveTransport) Write(address, page, bank, offset uint8, data []byte) error {
	return t.io("write", address, page, bank, offset, data)
}
func (t *LiveTransport) Close() error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.native != nil {
		t.native.close()
		t.native = nil
	}
	return nil
}

func (x *Xcvr) raw(name string, concept int32, args ...queryArgs) ([]byte, error) {
	if !x.mu.TryLock() {
		return nil, invalid("overlapping call or callback re-entry")
	}
	defer x.mu.Unlock()
	return x.rawLocked(name, concept, args...)
}
func (x *Xcvr) rawLocked(name string, concept int32, args ...queryArgs) ([]byte, error) {
	if x.native == nil {
		return nil, invalid("Module is closed")
	}
	return x.native.raw(name, concept, args...)
}
func (x *Xcvr) call(name string, concept int32, out any, args ...queryArgs) error {
	if !x.mu.TryLock() {
		return invalid("overlapping call or callback re-entry")
	}
	defer x.mu.Unlock()
	data, e := x.rawLocked(name, concept, args...)
	if e != nil {
		return e
	}
	if e = decodeJSON(data, out); e != nil {
		return &Error{Kind: "invalid_data", Message: e.Error()}
	}
	return nil
}

// Summary contains the available passive areas, acquired as one operation.
type Summary struct {
	Standard Standard  `json:"standard"`
	Identity *Identity `json:"identity,omitempty"`
	Media    *Media    `json:"media,omitempty"`
	Readings *Readings `json:"readings,omitempty"`
	Health   *Health   `json:"health,omitempty"`
	Status   *Status   `json:"status,omitempty"`
}

func (x *Xcvr) Summary() (*Summary, error) {
	var result Summary
	if err := x.call("read_summary", 0, &result); err != nil {
		return nil, err
	}
	return &result, nil
}

func (x *Xcvr) Standard() (*Standard, error) {
	var r Standard
	e := x.call("get_standard", 0, &r)
	return &r, e
}
func (x *Xcvr) Get(concept string) (*Value, error) {
	code, ok := ConceptCodes[concept]
	if !ok {
		return nil, invalid("Unknown concept: " + concept)
	}
	var r Value
	e := x.call("get_value", code, &r)
	return &r, e
}
func (x *Xcvr) Supports(concept string) (*Capability, error) {
	code, ok := ConceptCodes[concept]
	if !ok {
		return nil, invalid("Unknown concept: " + concept)
	}
	var r Capabilities
	if e := x.call("check_support", code, &r); e != nil {
		return nil, e
	}
	if len(r.Capabilities) != 1 {
		return nil, &Error{Kind: "invalid_data", Message: "Expected one capability"}
	}
	return &r.Capabilities[0], nil
}
func (x *Xcvr) Capabilities() (*Capabilities, error) {
	var r Capabilities
	e := x.call("list_capabilities", 0, &r)
	return &r, e
}
func (x *Xcvr) Close() error {
	if !x.mu.TryLock() {
		return invalid("overlapping Close or callback re-entry")
	}
	defer x.mu.Unlock()
	if x.native != nil {
		x.native.close()
		x.native = nil
	}
	return nil
}
func nativeError(data []byte) error {
	var e Error
	// The unexported cause is not part of the JSON shape.
	var obj struct {
		Kind    string  `json:"kind"`
		Subject *string `json:"subject,omitempty"`
		Message string  `json:"message"`
	}
	if err := decodeJSON(data, &obj); err != nil {
		return &Error{Kind: "invalid_data", Message: err.Error()}
	}
	e.Kind, e.Subject, e.Message = obj.Kind, obj.Subject, obj.Message
	return &e
}

// CanonicalJSON serializes generated typed results or their plain JSON values
// according to RFC 8785. Counts are binary64 JSON numbers: uint64 values above
// 2^53 must be exactly representable, and use ECMAScript's shortest spelling.
func CanonicalJSON(v any) ([]byte, error) {
	p, e := plainResult(reflect.ValueOf(v))
	if e != nil {
		return nil, e
	}
	var b strings.Builder
	if e = writeJSON(&b, p); e != nil {
		return nil, e
	}
	data := []byte(b.String())
	// Validate constructed typed results with the same generated shape rules.
	// Plain JSON values have no vocabulary-specific shape to validate.
	t := reflect.TypeOf(v)
	if t != nil {
		for t.Kind() == reflect.Pointer {
			t = t.Elem()
		}
		if t.Kind() == reflect.Struct {
			if err := decodeJSON(data, reflect.New(t).Interface()); err != nil {
				return nil, err
			}
		}
	}
	return data, nil
}
func writeJSON(b *strings.Builder, v any) error {
	if v == nil {
		b.WriteString("null")
		return nil
	}
	rv := reflect.ValueOf(v)
	switch rv.Kind() {
	case reflect.String:
		return writeString(b, rv.String())
	case reflect.Bool:
		b.WriteString(strconv.FormatBool(rv.Bool()))
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		n := rv.Uint()
		f := float64(n)
		if f >= math.Exp2(64) || uint64(f) != n {
			return fmt.Errorf("count not exactly representable as binary64")
		}
		b.WriteString(number(f))
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		n := rv.Int()
		f := float64(n)
		if f >= math.Exp2(63) || f < -math.Exp2(63) || int64(f) != n {
			return fmt.Errorf("integer not exactly representable")
		}
		b.WriteString(number(f))
	case reflect.Float64, reflect.Float32:
		f := rv.Float()
		if math.IsNaN(f) || math.IsInf(f, 0) {
			return fmt.Errorf("non-finite number")
		}
		b.WriteString(number(f))
	case reflect.Slice, reflect.Array:
		b.WriteByte('[')
		for i := 0; i < rv.Len(); i++ {
			if i > 0 {
				b.WriteByte(',')
			}
			if e := writeJSON(b, rv.Index(i).Interface()); e != nil {
				return e
			}
		}
		b.WriteByte(']')
	case reflect.Map:
		if rv.Type().Key().Kind() != reflect.String {
			return fmt.Errorf("object keys must be strings")
		}
		keys := rv.MapKeys()
		sort.Slice(keys, func(i, j int) bool {
			a, c := utf16.Encode([]rune(keys[i].String())), utf16.Encode([]rune(keys[j].String()))
			for k := 0; k < len(a) && k < len(c); k++ {
				if a[k] != c[k] {
					return a[k] < c[k]
				}
			}
			return len(a) < len(c)
		})
		b.WriteByte('{')
		for i, k := range keys {
			if i > 0 {
				b.WriteByte(',')
			}
			if e := writeString(b, k.String()); e != nil {
				return e
			}
			b.WriteByte(':')
			if e := writeJSON(b, rv.MapIndex(k).Interface()); e != nil {
				return e
			}
		}
		b.WriteByte('}')
	default:
		return fmt.Errorf("not a plain JSON value: %T", v)
	}
	return nil
}
func writeString(b *strings.Builder, s string) error {
	if !utf8.ValidString(s) {
		return fmt.Errorf("invalid UTF-8")
	}
	b.WriteByte('"')
	for _, r := range s {
		switch r {
		case '"':
			b.WriteString(`\"`)
		case '\\':
			b.WriteString(`\\`)
		case '\b':
			b.WriteString(`\b`)
		case '\t':
			b.WriteString(`\t`)
		case '\n':
			b.WriteString(`\n`)
		case '\f':
			b.WriteString(`\f`)
		case '\r':
			b.WriteString(`\r`)
		default:
			if r < 32 {
				fmt.Fprintf(b, `\u%04x`, r)
			} else {
				b.WriteRune(r)
			}
		}
	}
	b.WriteByte('"')
	return nil
}
func number(f float64) string {
	if f == 0 {
		return "0"
	}
	s := strconv.FormatFloat(f, 'e', -1, 64)
	parts := strings.Split(s, "e")
	exp, _ := strconv.Atoi(parts[1])
	negative := ""
	mant := parts[0]
	if mant[0] == '-' {
		negative = "-"
		mant = mant[1:]
	}
	digits := strings.ReplaceAll(mant, ".", "")
	if exp < -6 || exp >= 21 {
		sign := ""
		if exp >= 0 {
			sign = "+"
		}
		return negative + mant + "e" + sign + strconv.Itoa(exp)
	}
	point := exp + 1
	if point <= 0 {
		return negative + "0." + strings.Repeat("0", -point) + digits
	}
	if point >= len(digits) {
		return negative + digits + strings.Repeat("0", point-len(digits))
	}
	return negative + digits[:point] + "." + digits[point:]
}
