// Inspect prints one capture's identity and the concepts that module supports.
//
// The only argument is a capture path or stem. Open is strict. Identity is the
// public canonical area JSON. Supported names come from one Capabilities call.
//
// Build from bindings/go after the native library exists:
//
//	cargo build -p openxcvr-unified --release
//	export OPENXCVR_UNIFIED_LIBRARY=<repo>/target/release/libopenxcvr_unified.so
//	go build -o inspect ./unified/examples/inspect
//	./inspect <capture-path-or-stem>
package main

import (
	"encoding/json"
	"fmt"
	"os"

	"github.com/OpenXCVR/openxcvr-lib/bindings/go/unified"
)

func main() {
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, "usage: inspect <capture-path>")
		os.Exit(2)
	}
	if err := inspect(os.Args[1]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func inspect(path string) error {
	module, err := unified.OpenPath(path)
	if err != nil {
		return err
	}
	defer func() { _ = module.Close() }()

	identity, err := module.Identity()
	if err != nil {
		return err
	}
	identityJSON, err := unified.CanonicalJSON(identity)
	if err != nil {
		return err
	}
	caps, err := module.Capabilities()
	if err != nil {
		return err
	}
	supported := make([]string, 0)
	for _, item := range caps.Capabilities {
		if item.Supported {
			supported = append(supported, item.Concept)
		}
	}
	document, err := json.Marshal(struct {
		Identity  json.RawMessage `json:"identity"`
		Supported []string        `json:"supported"`
	}{Identity: identityJSON, Supported: supported})
	if err != nil {
		return err
	}
	fmt.Println(string(document))
	return nil
}
