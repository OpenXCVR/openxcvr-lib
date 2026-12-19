//go:build !cgo || (!linux && !darwin)

package unified

import "runtime"

func openNative(source string, input openInput, opts openOptions) (backend, error) {
	return nil, &LibraryNotFoundError{Detail: "the unified native backend is unavailable for " + runtime.GOOS + "; the unified API needs cgo on Linux or macOS"}
}
