//go:build cgo && (linux || darwin)

package unified

/*
#cgo linux LDFLAGS: -ldl
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <dlfcn.h>
// Self-contained ABI declarations: no sibling checkout or link-time library.
typedef struct { size_t size; bool assume_nearest_revision; } options;
typedef int32_t (*callback)(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t);
typedef struct { size_t size; void *ctx; callback read; callback write; } transport;
extern int32_t goUnifiedRead(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t);
extern int32_t goUnifiedWrite(void*,uint8_t,uint8_t,uint8_t,uint8_t,uint8_t*,size_t);
static transport make_transport(void *ctx, bool write) {
 transport t = {sizeof(transport),ctx,goUnifiedRead,write ? goUnifiedWrite : NULL}; return t;
}
typedef int32_t (*open_path_fn)(const char*,const options*,void**,void**);
typedef int32_t (*open_bytes_fn)(const uint8_t*,size_t,const options*,void**,void**);
typedef int32_t (*open_transport_fn)(const transport*,const options*,void**,void**);
typedef int32_t (*json_fn)(void*,char**,size_t*);
typedef int32_t (*concept_fn)(void*,int32_t,char**,size_t*);
typedef void (*free_fn)(void*);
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
	"runtime"
	"runtime/cgo"
	"strings"
	"sync"
	"sync/atomic"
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

func loadLibrary() error {
	library.once.Do(func() {
		// dlerror is thread-local, including across adjacent cgo calls.
		runtime.LockOSThread()
		defer runtime.UnlockOSThread()
		path, configured := os.LookupEnv("OPENXCVR_UNIFIED_LIBRARY")
		if !configured {
			path = "libopenxcvr_unified.so"
			if runtime.GOOS == "darwin" {
				path = "libopenxcvr_unified.dylib"
			}
		}
		cp := C.CString(path)
		defer C.free(unsafe.Pointer(cp))
		lib := C.dlopen(cp, C.RTLD_NOW|C.RTLD_LOCAL)
		fail := func(detail string) { library.err = &LibraryNotFoundError{Path: path, Detail: detail} }
		if lib == nil {
			fail(C.GoString(C.dlerror()))
			return
		}
		functions := map[string]unsafe.Pointer{}
		names := []string{"open_path", "open_bytes", "open_transport", "close", "get_standard_json", "read_summary_json", "list_capabilities_json", "check_support_json", "get_value_json", "error_to_json", "error_free", "string_free"}
		// Only concept-bearing areas have an ABI entry point. A missing required
		// area symbol is a load failure, not an optional NULL call.
		for t, area := range areaTypes {
			if t.NumField() > 1 {
				names = append(names, "read_"+AreaCalls[area]+"_json")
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
				fail(msg)
				C.dlclose(lib)
				return
			}
			functions[name] = p
		}
		library.functions = functions // publish only the complete table; never unload.
	})
	return library.err
}

type transportAdapter struct {
	transport Transport
	pending   error
}
type nativeBackend struct {
	handle  unsafe.Pointer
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
		C.call_free(library.functions["close"], n.handle)
		n.handle = nil
	}
	n.releaseTransport()
}
func (n *nativeBackend) pending() error {
	if n.adapter != nil && n.adapter.pending != nil {
		e := n.adapter.pending
		n.adapter.pending = nil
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
func (n *nativeBackend) raw(name string, concept int32) ([]byte, error) {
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
	if name == "check_support" || name == "get_value" {
		status = C.call_concept(fn, n.handle, C.int32_t(concept), &out, &length)
	} else {
		status = C.call_json(fn, n.handle, &out, &length)
	}
	data, err := copiedJSON(status, out, length)
	if e := n.pending(); e != nil {
		return nil, e
	}
	return data, err
}
func openNative(source, path string, data []byte, t Transport, opts openOptions) (result backend, err error) {
	if err = loadLibrary(); err != nil {
		return nil, err
	}
	if source == "path" && (strings.ContainsRune(path, 0) || !utf8.ValidString(path)) {
		return nil, invalid("Path must be UTF-8 without NUL")
	}
	if source == "transport" && t == nil {
		return nil, invalid("Transport is nil")
	}
	n := &nativeBackend{}
	success := false
	defer func() {
		if !success {
			n.close()
		}
	}()
	options := C.options{size: C.size_t(C.sizeof_options), assume_nearest_revision: C.bool(opts.assume)}
	var nativeErr unsafe.Pointer
	var status C.int32_t
	switch source {
	case "path":
		p := C.CString(path)
		defer C.free(unsafe.Pointer(p))
		status = C.call_path(library.functions["open_path"], p, &options, &n.handle, &nativeErr)
	case "bytes":
		p := C.CBytes(data)
		defer C.free(p)
		status = C.call_bytes(library.functions["open_bytes"], (*C.uint8_t)(p), C.size_t(len(data)), &options, &n.handle, &nativeErr)
	case "transport":
		n.adapter = &transportAdapter{transport: t}
		n.token = cgo.NewHandle(n.adapter)
		n.slot = C.malloc(C.size_t(unsafe.Sizeof(C.uintptr_t(0))))
		*(*C.uintptr_t)(n.slot) = C.uintptr_t(n.token)
		liveCallbackHandles.Add(1)
		_, write := t.(writableTransport)
		transport := C.make_transport(n.slot, C.bool(write))
		status = C.call_transport(library.functions["open_transport"], &transport, &options, &n.handle, &nativeErr)
	default:
		return nil, invalid("Unknown source")
	}
	if nativeErr != nil {
		defer C.call_free(library.functions["error_free"], nativeErr)
	}
	if e := n.pending(); e != nil {
		return nil, e
	}
	if status != 0 {
		if nativeErr == nil {
			return nil, &Error{Kind: "invalid_data", Message: fmt.Sprintf("Open failed without error: %d", status)}
		}
		var out *C.char
		var length C.size_t
		s := C.call_json(library.functions["error_to_json"], nativeErr, &out, &length)
		b, e := copiedJSON(s, out, length)
		if e != nil {
			return nil, e
		}
		return nil, nativeError(b)
	}
	if n.handle == nil {
		return nil, &Error{Kind: "invalid_data", Message: "Open returned no handle"}
	}
	success = true
	return n, nil
}
