//go:build cgo && (linux || darwin)

package unified

/*
#include <stddef.h>
#include <stdint.h>
*/
import "C"

import (
	"fmt"
	"runtime/cgo"
	"unsafe"
)

// The C-owned slot holds an integer, never a Go pointer. Both callbacks contain
// panics and use a named status so recovery can never accidentally report 0.
//
//export goUnifiedRead
func goUnifiedRead(ctx unsafe.Pointer, addr, page, bank, offset C.uint8_t, buf *C.uint8_t, length C.size_t) (status C.int32_t) {
	status = -1
	var adapter *transportAdapter
	defer func() {
		if value := recover(); value != nil {
			if adapter != nil {
				adapter.pending = fmt.Errorf("transport read panic: %v", value)
			}
			status = -1
		}
	}()
	adapter = cgo.Handle(*(*C.uintptr_t)(ctx)).Value().(*transportAdapter)
	if adapter.pending != nil {
		return -1
	}
	adapter.pending = adapter.transport.Read(uint8(addr), uint8(page), uint8(bank), uint8(offset), unsafe.Slice((*byte)(unsafe.Pointer(buf)), int(length)))
	if adapter.pending != nil {
		return -1
	}
	return 0
}

//export goUnifiedWrite
func goUnifiedWrite(ctx unsafe.Pointer, addr, page, bank, offset C.uint8_t, buf *C.uint8_t, length C.size_t) (status C.int32_t) {
	status = -1
	var adapter *transportAdapter
	defer func() {
		if value := recover(); value != nil {
			if adapter != nil {
				adapter.pending = fmt.Errorf("transport write panic: %v", value)
			}
			status = -1
		}
	}()
	adapter = cgo.Handle(*(*C.uintptr_t)(ctx)).Value().(*transportAdapter)
	if adapter.pending != nil {
		return -1
	}
	adapter.pending = adapter.transport.(writableTransport).Write(uint8(addr), uint8(page), uint8(bank), uint8(offset), unsafe.Slice((*byte)(unsafe.Pointer(buf)), int(length)))
	if adapter.pending != nil {
		return -1
	}
	return 0
}
