//go:build cgo && (linux || darwin)

package unified

/*
#cgo linux LDFLAGS: -ldl
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <dlfcn.h>
// Self-contained ABI declarations: no sibling checkout or link-time library.
#define OPENXCVR_UNIFIED_ABI_VERSION 1u
static uint32_t call_abi_version(void *fn) { return ((uint32_t (*)(void))fn)(); }
typedef struct { size_t size; bool assume_nearest_revision; bool acknowledge_startup_interrupt; } options;
typedef int32_t (*callback)(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t);
typedef struct { size_t size; void *ctx; callback read; callback write; } transport;
extern int32_t goUnifiedRead(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t);
extern int32_t goUnifiedWrite(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t);
static transport make_transport(void *ctx, bool write) {
 transport t = {sizeof(transport),ctx,goUnifiedRead,write ? goUnifiedWrite : NULL}; return t;
}
typedef struct { const uint8_t *data; size_t len; } byte_span;
typedef struct { const char *label; byte_span bytes; } page_input;
typedef int32_t (*open_pages_fn)(const page_input*,size_t,const options*,void**,void**);
typedef int32_t (*open_number_fn)(uint32_t,const options*,void**,void**);
typedef int32_t (*io_fn)(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t,void**);
typedef int32_t (*write_fn)(void*,uint8_t,uint8_t,uint8_t,uint8_t,const uint8_t*,size_t,void**);
typedef int32_t (*field_fn)(void*,const char*,uint16_t,char**,size_t*);
typedef int32_t (*page_fn)(void*,uint8_t,const char*,char**,size_t*);
static int32_t call_pages(void *fn,page_input *v,size_t n,options *o,void **h,void **e){return ((open_pages_fn)fn)(v,n,o,h,e);}
static int32_t call_number(void *fn,uint32_t v,options *o,void **h,void **e){return ((open_number_fn)fn)(v,o,h,e);}
static int32_t call_read(void *fn,void *h,uint8_t a,uint8_t p,uint8_t b,uint8_t o,uint8_t *d,size_t l,void **e){return ((io_fn)fn)(h,a,p,b,o,d,l,e);}
static int32_t call_write(void *fn,void *h,uint8_t a,uint8_t p,uint8_t b,uint8_t o,const uint8_t *d,size_t l,void **e){return ((write_fn)fn)(h,a,p,b,o,d,l,e);}
static int32_t call_field(void *fn,void *h,const char *name,uint16_t lane,char **out,size_t *len){return ((field_fn)fn)(h,name,lane,out,len);}
static int32_t call_page(void *fn,void *h,uint8_t bank,const char *page,char **out,size_t *len){return ((page_fn)fn)(h,bank,page,out,len);}
typedef int32_t (*open_path_fn)(const char*,const options*,void**,void**);
typedef int32_t (*open_bytes_fn)(const uint8_t*,size_t,const options*,void**,void**);
typedef int32_t (*open_transport_fn)(const transport*,const options*,void**,void**);
typedef int32_t (*json_fn)(void*,char**,size_t*);
typedef int32_t (*concept_fn)(void*,int32_t,char**,size_t*);
typedef void (*free_fn)(void*);
typedef int32_t (*plan_fn)(void*,int32_t,uint16_t,uint8_t,void**,void**);
typedef int32_t (*check_fn)(const void*,const byte_span*,size_t,bool*,void**);
typedef int32_t (*begin_firmware_fn)(const void*,const uint8_t*,size_t,void**,void**);
typedef int32_t (*begin_application_fn)(const void*,uint8_t,const uint16_t*,size_t,void**,void**);
typedef int32_t (*begin_diagnostics_fn)(const void*,const uint16_t*,size_t,void**,void**);
typedef int32_t (*report_fn)(void*,int32_t,const uint8_t*,size_t,uint64_t,void**);
static int32_t call_begin_firmware(void *fn,void *h,const uint8_t *image,size_t n,void **out,void **err){return ((begin_firmware_fn)fn)(h,image,n,out,err);}
static int32_t call_begin_application(void *fn,void *h,uint8_t application,const uint16_t *lanes,size_t n,void **out,void **err){return ((begin_application_fn)fn)(h,application,lanes,n,out,err);}
static int32_t call_begin_diagnostics(void *fn,void *h,const uint16_t *lanes,size_t n,void **out,void **err){return ((begin_diagnostics_fn)fn)(h,lanes,n,out,err);}
static int32_t call_report(void *fn,void *p,int32_t kind,const uint8_t *data,size_t n,uint64_t elapsed,void **err){return ((report_fn)fn)(p,kind,data,n,elapsed,err);}

static int32_t call_plan(void *fn,void *h,int32_t c,uint16_t lane,uint8_t on,void **out,void **err){return ((plan_fn)fn)(h,c,lane,on,out,err);}
static int32_t call_plan_check(void *fn,void *plan,const byte_span *spans,size_t count,bool *ok,void **err){return ((check_fn)fn)(plan,spans,count,ok,err);}

static int32_t call_path(void *fn,char *path,options *o,void **out,void **err){return ((open_path_fn)fn)(path,o,out,err);}
static int32_t call_bytes(void *fn,uint8_t *data,size_t len,options *o,void **out,void **err){return ((open_bytes_fn)fn)(data,len,o,out,err);}
static int32_t call_transport(void *fn,transport *t,options *o,void **out,void **err){return ((open_transport_fn)fn)(t,o,out,err);}
static int32_t call_json(void *fn,void *h,char **out,size_t *len){return ((json_fn)fn)(h,out,len);}
static int32_t call_concept(void *fn,void *h,int32_t c,char **out,size_t *len){return ((concept_fn)fn)(h,c,out,len);}
static void call_free(void *fn,void *p){((free_fn)fn)(p);}
*/
import "C"

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"runtime/cgo"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"
	"unsafe"
)

var library struct {
	once      sync.Once
	functions map[string]unsafe.Pointer
	err       error
}

// liveCallbackHandles is also an ownership test hook; it counts only this package.
var liveCallbackHandles atomic.Int64

func nativeLibraryName() string {
	if runtime.GOOS == "darwin" {
		return "libopenxcvr_unified.dylib"
	}
	return "libopenxcvr_unified.so"
}

func loadLibrary() error {
	library.once.Do(func() {
		// dlerror is thread-local, including across adjacent cgo calls.
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		if override, configured := os.LookupEnv("OPENXCVR_UNIFIED_LIBRARY"); configured {
			functions, err := loadLibraryCandidate(override, true)
			if err != nil {
				library.err = &LibraryNotFoundError{Path: override, Detail: "OPENXCVR_UNIFIED_LIBRARY: " + err.Error()}
				return
			}
			library.functions = functions
			return
		}

		name := nativeLibraryName()
		var failures []string
		try := func(path string, file bool) bool {
			functions, err := loadLibraryCandidate(path, file)
			if err != nil {
				failures = append(failures, fmt.Sprintf("%q: %v", path, err))
				return false
			}
			library.functions = functions
			return true
		}
		if exe, err := os.Executable(); err == nil && filepath.IsAbs(exe) {
			if try(filepath.Join(filepath.Dir(exe), "..", "lib", name), true) {
				return
			}
		}
		if runtime.GOOS == "darwin" {
			// A bare dlopen name on macOS can search the current directory.
			if try("@rpath/"+name, false) || try("/usr/local/lib/"+name, false) || try("/usr/lib/"+name, false) {
				return
			}
		} else if try(name, false) {
			return
		}
		library.err = &LibraryNotFoundError{Path: name, Detail: strings.Join(failures, "; ")}
	})
	return library.err
}

func loadLibraryCandidate(path string, file bool) (map[string]unsafe.Pointer, error) {
	var requested os.FileInfo
	if file {
		if path == "" {
			return nil, fmt.Errorf("expected a path, not an empty value")
		}
		// Pass a path, not a soname, even for an explicitly named relative file.
		if !filepath.IsAbs(path) {
			cwd, err := os.Getwd()
			if err != nil {
				return nil, err
			}
			path = cwd + string(os.PathSeparator) + path
		}
		info, err := os.Stat(path)
		if err != nil {
			return nil, err
		}
		if !info.Mode().IsRegular() {
			return nil, fmt.Errorf("not a regular library file")
		}
		requested = info
	}
	cp := C.CString(path)
	defer C.free(unsafe.Pointer(cp))
	C.dlerror()
	lib := C.dlopen(cp, C.RTLD_NOW|C.RTLD_LOCAL)
	if lib == nil {
		return nil, fmt.Errorf("%s", C.GoString(C.dlerror()))
	}
	functions := map[string]unsafe.Pointer{}
	// Identify the library by its original open symbol, then check the ABI
	// version before binding the rest of the entry points.
	names := []string{"open_path", "abi_version", "open_bytes", "open_transport", "close", "get_standard_json", "read_summary_json", "list_capabilities_json", "check_support_json", "get_value_json", "error_to_json", "error_free", "string_free",
		"open_pages", "open_eeprom", "open_i2c", "open_i2c_path", "open_kmod",
		"open_eeprom_transport", "open_i2c_transport", "open_i2c_path_transport",
		"transport_read", "transport_write", "transport_close", "read_field_json",
		"read_field_clearing_json", "read_raw_page_json", "read_raw_page_clearing_json",
		"read_family_json", "read_family_clearing_json", "plan_control", "begin_control",
		"control_plan_to_json", "control_plan_check", "control_plan_free", "step_free",
		"begin_firmware_update", "begin_select_application", "begin_diagnostics",
		"procedure_next_json", "procedure_report", "procedure_free"}
	// Only callable, concept-bearing areas have an ABI entry point. A
	// missing required symbol is a load failure, not an optional NULL call.
	for t, area := range areaTypes {
		if call, ok := AreaCalls[area]; ok && t.NumField() > 1 {
			names = append(names, "read_"+call+"_json")
		}
	}
	for _, name := range names {
		symbol := C.CString("openxcvr_unified_" + name)
		C.dlerror()
		p := C.dlsym(lib, symbol)
		C.free(unsafe.Pointer(symbol))
		detail := C.dlerror()
		if detail != nil || p == nil {
			msg := "missing symbol openxcvr_unified_" + name
			if detail != nil {
				msg += ": " + C.GoString(detail)
			}
			C.dlclose(lib)
			return nil, fmt.Errorf("%s", msg)
		}
		if name == "abi_version" {
			const expected = C.OPENXCVR_UNIFIED_ABI_VERSION
			if actual := C.call_abi_version(p); actual != expected {
				C.dlclose(lib)
				return nil, fmt.Errorf("ABI version mismatch: expected %d, got %d", expected, actual)
			}
			continue
		}
		functions[name] = p
	}
	if requested != nil && runtime.GOOS == "darwin" {
		// DYLD_LIBRARY_PATH can substitute even for an absolute path.
		var image C.Dl_info
		if C.dladdr(functions["open_path"], &image) == 0 || image.dli_fname == nil {
			C.dlclose(lib)
			return nil, fmt.Errorf("cannot identify the library mapped by dyld")
		}
		actual := C.GoString(image.dli_fname)
		if info, err := os.Stat(actual); err != nil || !os.SameFile(requested, info) {
			C.dlclose(lib)
			return nil, fmt.Errorf("dyld mapped a different library: %q", actual)
		}
	}
	return functions, nil // publish only the complete table; never unload.
}

type transportAdapter struct {
	transport Transport
	pending   error
}
type nativeBackend struct {
	handle  unsafe.Pointer
	live    bool
	adapter *transportAdapter
	slot    unsafe.Pointer
	token   cgo.Handle
}

func (n *nativeBackend) releaseTransport() {
	if n.slot != nil {
		n.token.Delete()
		C.free(n.slot)
		n.slot = nil
		n.adapter = nil
		liveCallbackHandles.Add(-1)
	}
}
func (n *nativeBackend) close() {
	if n.handle != nil {
		name := "close"
		if n.live {
			name = "transport_close"
		}
		C.call_free(library.functions[name], n.handle)
		n.handle = nil
	}
	n.releaseTransport()
}
func (n *nativeBackend) pending(native error) error {
	if n.adapter != nil && n.adapter.pending != nil {
		e := n.adapter.pending
		n.adapter.pending = nil
		if reported, ok := native.(*Error); ok {
			reported.cause = e
			reported.Message += " " + e.Error()
			return reported
		}
		return &Error{Kind: "transport", Message: e.Error(), cause: e}
	}
	return nil
}
func copiedJSON(status C.int32_t, out *C.char, length C.size_t) ([]byte, error) {
	if out == nil {
		return nil, &Error{Kind: "invalid_data", Message: "Native call returned no JSON"}
	}
	defer C.call_free(library.functions["string_free"], unsafe.Pointer(out))
	// Copy before freeing without C.GoBytes' signed 32-bit length truncation.
	if uint64(length) > uint64(^uint(0)>>1) {
		return nil, &Error{Kind: "invalid_data", Message: "Native JSON too large"}
	}
	data := append([]byte(nil), unsafe.Slice((*byte)(unsafe.Pointer(out)), int(length))...)
	if status != 0 {
		return nil, nativeError(data)
	}
	return data, nil
}
func (n *nativeBackend) raw(name string, concept int32, args ...queryArgs) ([]byte, error) {
	fn := library.functions[name+"_json"]
	if fn == nil {
		return nil, &Error{Kind: "unsupported", Message: "Area is not implemented by this library"}
	}
	if n.adapter != nil {
		n.adapter.pending = nil
	}
	var out *C.char
	var length C.size_t
	var status C.int32_t
	if len(args) != 0 {
		in := args[0]
		if !validText(in.text) {
			return nil, invalid("Expected UTF-8 without NUL")
		}
		text := C.CString(in.text)
		defer C.free(unsafe.Pointer(text))
		if strings.HasPrefix(name, "read_field") {
			status = C.call_field(fn, n.handle, text, C.uint16_t(in.lane), &out, &length)
		} else {
			status = C.call_page(fn, n.handle, C.uint8_t(in.bank), text, &out, &length)
		}
	} else if name == "check_support" || name == "get_value" {
		status = C.call_concept(fn, n.handle, C.int32_t(concept), &out, &length)
	} else {
		status = C.call_json(fn, n.handle, &out, &length)
	}
	data, err := copiedJSON(status, out, length)
	if e := n.pending(err); e != nil {
		return nil, e
	}
	return data, err
}

// A control plan is independent of the handle and immutable in the core.
// Copies of the Go value share this owner through the check method value.
type nativePlan struct{ pointer unsafe.Pointer }

func (p *nativePlan) check(readback [][]byte) (bool, error) {
	spans := make([]C.byte_span, len(readback))
	var pinned runtime.Pinner
	defer pinned.Unpin()
	for i, bytes := range readback {
		if len(bytes) != 0 {
			pinned.Pin(&bytes[0])
			spans[i].data = (*C.uint8_t)(unsafe.Pointer(&bytes[0]))
		}
		spans[i].len = C.size_t(len(bytes))
	}
	var confirmed C.bool
	var nativeErr unsafe.Pointer
	status := C.call_plan_check(library.functions["control_plan_check"], p.pointer,
		unsafe.SliceData(spans), C.size_t(len(spans)), &confirmed, &nativeErr)
	runtime.KeepAlive(p)
	return bool(confirmed), ownedError(status, nativeErr)
}

func (n *nativeBackend) planControlRaw(concept int32, lane uint16, on uint8) error {
	if n.adapter != nil {
		n.adapter.pending = nil
	}
	var pointer, nativeErr unsafe.Pointer
	status := C.call_plan(library.functions["plan_control"], n.handle, C.int32_t(concept), C.uint16_t(lane), C.uint8_t(on), &pointer, &nativeErr)
	err := ownedError(status, nativeErr)
	if pending := n.pending(err); pending != nil {
		err = pending
	}
	if pointer != nil {
		C.call_free(library.functions["control_plan_free"], pointer)
	}
	return err
}

func (n *nativeBackend) beginControlRaw(concept int32, lane uint16, on uint8) error {
	var step, nativeErr unsafe.Pointer
	status := C.call_plan(library.functions["begin_control"], n.handle, C.int32_t(concept), C.uint16_t(lane), C.uint8_t(on), &step, &nativeErr)
	err := ownedError(status, nativeErr)
	if step != nil {
		C.call_free(library.functions["step_free"], step)
	}
	return err
}

func (n *nativeBackend) planControl(concept int32, lane uint16, on bool) (*ControlPlan, error) {
	if n.adapter != nil {
		n.adapter.pending = nil
	}
	var pointer, nativeErr unsafe.Pointer
	var onByte C.uint8_t
	if on {
		onByte = 1
	}
	status := C.call_plan(library.functions["plan_control"], n.handle, C.int32_t(concept), C.uint16_t(lane), onByte, &pointer, &nativeErr)
	err := ownedError(status, nativeErr)
	if pending := n.pending(err); pending != nil {
		err = pending
	}
	if err != nil {
		C.call_free(library.functions["control_plan_free"], pointer)
		return nil, err
	}
	var out *C.char
	var length C.size_t
	status = C.call_json(library.functions["control_plan_to_json"], pointer, &out, &length)
	data, err := copiedJSON(status, out, length)
	var result ControlPlan
	if err == nil {
		if decodeErr := decodeJSON(data, &result); decodeErr != nil {
			err = &Error{Kind: "invalid_data", Message: decodeErr.Error()}
		}
	}
	if err != nil {
		C.call_free(library.functions["control_plan_free"], pointer)
		return nil, err
	}
	owner := &nativePlan{pointer}
	runtime.SetFinalizer(owner, func(p *nativePlan) { C.call_free(library.functions["control_plan_free"], p.pointer) })
	result.check = owner.check
	return &result, nil
}

type nativeProcedure struct{ pointer unsafe.Pointer }

func (n *nativeBackend) beginProcedure(name string, image []byte, application uint8, lanes []uint16) (procedureBackend, error) {
	var pointer, nativeErr unsafe.Pointer
	var status C.int32_t
	fn := library.functions["begin_"+name]
	data := (*C.uint16_t)(unsafe.Pointer(unsafe.SliceData(lanes)))
	switch name {
	case "firmware_update":
		status = C.call_begin_firmware(fn, n.handle, (*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(image))), C.size_t(len(image)), &pointer, &nativeErr)
	case "select_application":
		status = C.call_begin_application(fn, n.handle, C.uint8_t(application), data, C.size_t(len(lanes)), &pointer, &nativeErr)
	case "diagnostics":
		status = C.call_begin_diagnostics(fn, n.handle, data, C.size_t(len(lanes)), &pointer, &nativeErr)
	default:
		return nil, invalid("Unknown procedure")
	}
	if err := ownedError(status, nativeErr); err != nil {
		return nil, err
	}
	return &nativeProcedure{pointer: pointer}, nil
}

func (p *nativeProcedure) next() (action ProcedureAction, err error) {
	var out *C.char
	var length C.size_t
	status := C.call_json(library.functions["procedure_next_json"], p.pointer, &out, &length)
	data, err := copiedJSON(status, out, length)
	if err == nil {
		if e := decodeJSON(data, &action); e != nil {
			err = &Error{Kind: "invalid_data", Message: e.Error()}
		}
	}
	return
}

func (p *nativeProcedure) report(kind int32, data []byte, elapsed time.Duration) error {
	var nativeErr unsafe.Pointer
	status := C.call_report(library.functions["procedure_report"], p.pointer, C.int32_t(kind),
		(*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(data))), C.size_t(len(data)), C.uint64_t(elapsed), &nativeErr)
	return ownedError(status, nativeErr)
}

func (p *nativeProcedure) close() { C.call_free(library.functions["procedure_free"], p.pointer) }

func validText(s string) bool { return !strings.ContainsRune(s, 0) && utf8.ValidString(s) }

func ownedError(status C.int32_t, nativeErr unsafe.Pointer) error {
	if nativeErr != nil {
		defer C.call_free(library.functions["error_free"], nativeErr)
	}
	if status == 0 {
		return nil
	}
	if nativeErr == nil {
		return &Error{Kind: "invalid_data", Message: fmt.Sprintf("Native call failed without error: %d", status)}
	}
	var out *C.char
	var length C.size_t
	s := C.call_json(library.functions["error_to_json"], nativeErr, &out, &length)
	data, err := copiedJSON(s, out, length)
	if err != nil {
		return err
	}
	return nativeError(data)
}

func (n *nativeBackend) transfer(operation string, address, page, bank, offset uint8, data []byte) error {
	if len(data) == 0 || len(data) > 256-int(offset) {
		return invalid("Invalid transport buffer length")
	}
	ptr := (*C.uint8_t)(unsafe.Pointer(&data[0]))
	fn := library.functions["transport_"+operation]
	var e unsafe.Pointer
	var status C.int32_t
	if operation == "read" {
		status = C.call_read(fn, n.handle, C.uint8_t(address), C.uint8_t(page), C.uint8_t(bank), C.uint8_t(offset), ptr, C.size_t(len(data)), &e)
	} else {
		status = C.call_write(fn, n.handle, C.uint8_t(address), C.uint8_t(page), C.uint8_t(bank), C.uint8_t(offset), ptr, C.size_t(len(data)), &e)
	}
	return ownedError(status, e)
}

func nativeOptions(opts openOptions) C.options {
	return C.options{size: C.size_t(C.sizeof_options), assume_nearest_revision: C.bool(opts.assume), acknowledge_startup_interrupt: C.bool(opts.acknowledge)}
}

func openNative(source string, input openInput, opts openOptions) (result backend, err error) {
	if err = loadLibrary(); err != nil {
		return nil, err
	}
	if source == "transport" && input.transport == nil {
		return nil, invalid("Transport is nil")
	}
	n := &nativeBackend{live: source != "transport" && strings.HasSuffix(source, "_transport")}
	success := false
	defer func() {
		if !success {
			n.close()
		}
	}()
	options := nativeOptions(opts)
	var nativeErr unsafe.Pointer
	var status C.int32_t
	fn := library.functions["open_"+source]
	switch source {
	case "path", "eeprom", "eeprom_transport", "i2c_path", "i2c_path_transport":
		if !validText(input.path) {
			return nil, invalid("Path must be UTF-8 without NUL")
		}
		p := C.CString(input.path)
		defer C.free(unsafe.Pointer(p))
		status = C.call_path(fn, p, &options, &n.handle, &nativeErr)
	case "i2c", "kmod", "i2c_transport":
		status = C.call_number(fn, C.uint32_t(input.number), &options, &n.handle, &nativeErr)
	case "bytes":
		p := C.CBytes(input.bytes)
		defer C.free(p)
		status = C.call_bytes(fn, (*C.uint8_t)(p), C.size_t(len(input.bytes)), &options, &n.handle, &nativeErr)
	case "pages":
		if len(input.pages) == 0 || len(input.pages) > 257 {
			return nil, invalid("Expected 1 to 257 labelled pages")
		}
		parts := make([]C.page_input, 0, len(input.pages))
		for label, bytes := range input.pages {
			if !validText(label) {
				return nil, invalid("Page label must be UTF-8 without NUL")
			}
			cLabel, data := C.CString(label), C.CBytes(bytes)
			defer C.free(unsafe.Pointer(cLabel))
			defer C.free(data)
			parts = append(parts, C.page_input{label: cLabel, bytes: C.byte_span{data: (*C.uint8_t)(data), len: C.size_t(len(bytes))}})
		}
		status = C.call_pages(fn, &parts[0], C.size_t(len(parts)), &options, &n.handle, &nativeErr)
	case "transport":
		t := input.transport
		n.adapter = &transportAdapter{transport: t}
		n.token = cgo.NewHandle(n.adapter)
		n.slot = C.malloc(C.size_t(unsafe.Sizeof(C.uintptr_t(0))))
		*(*C.uintptr_t)(n.slot) = C.uintptr_t(n.token)
		liveCallbackHandles.Add(1)
		_, write := t.(writableTransport)
		transport := C.make_transport(n.slot, C.bool(write))
		status = C.call_transport(fn, &transport, &options, &n.handle, &nativeErr)
	default:
		return nil, invalid("Unknown source")
	}
	err = ownedError(status, nativeErr)
	if e := n.pending(err); e != nil {
		return nil, e
	}
	if err != nil {
		return nil, err
	}
	if n.handle == nil {
		return nil, &Error{Kind: "invalid_data", Message: "Open returned no handle"}
	}
	success = true
	return n, nil
}
