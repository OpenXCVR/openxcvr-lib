//go:build !cgo || (!linux && !darwin)

package unified

func openNative(source string, input openInput, opts openOptions) (backend, error) {
	return nil, &LibraryNotFoundError{Detail: "the unified API needs cgo on Linux or macOS"}
}
