package unified

import (
	"errors"
	"testing"
)

func TestNativeErrorNotReady(t *testing.T) {
	// The native error-kind code for not_ready is 9; its JSON kind decodes here.
	err := nativeError([]byte(`{"kind":"not_ready","message":"module is not ready"}`))
	var e *Error
	if !errors.As(err, &e) || e.Kind != "not_ready" {
		t.Fatalf("expected not_ready, got %v", err)
	}
}
