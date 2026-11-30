//go:build cgo && (linux || darwin)

package unified

import (
	"bytes"
	"encoding/hex"
	"fmt"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type pageChange struct {
	at   int
	data []byte
}
type reaction struct {
	trigger pageChange
	sets    []pageChange
}

func TestUnifiedSteppers(t *testing.T) {
	for _, procedure := range []string{"firmware", "application", "diagnostics"} {
		scenarios := []string{"success", "failure"}
		if procedure == "diagnostics" {
			scenarios = append(scenarios, "transport")
		}
		for _, suffix := range scenarios {
			t.Run(procedure+"/"+suffix, func(t *testing.T) {
				fail := suffix == "failure"
				var pages [256 * 256]byte
				var reactions []reaction
				for _, line := range strings.Split(strings.TrimSpace(string(readFile(t, filepath.Join(root, "tests/fixtures/unified-steppers", procedure+".script")))), "\n") {
					var op, encoded string
					var page, offset int
					_, err := fmt.Sscan(line, &op, &page, &offset, &encoded)
					requireNoError(t, err)
					data, err := hex.DecodeString(encoded)
					requireNoError(t, err)
					change := pageChange{page*256 + offset, data}
					switch {
					case op == "on":
						reactions = append(reactions, reaction{trigger: change})
					case op != "set":
						t.Fatalf("invalid script line %q", line)
					case len(reactions) == 0:
						copy(pages[change.at:], data)
					default:
						last := &reactions[len(reactions)-1]
						last.sets = append(last.sets, change)
					}
				}
				x, err := OpenBytes(pages[:256])
				requireNoError(t, err)
				t.Cleanup(func() { requireNoError(t, x.Close()) })
				var step *Procedure
				var failure string
				switch procedure {
				case "firmware":
					step, err = x.PlanFirmwareUpdate([]byte{0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15})
					if fail {
						pages[37] = 0x81
					}
					failure = "mailbox_busy"
				case "application":
					step, err = x.PlanSelectApplication(1, []uint16{2, 3})
					failure = "configuration_failed"
				case "diagnostics":
					step, err = x.PlanDiagnostics([]uint16{1})
					failure = "wait_out_of_bounds"
				}
				if suffix == "transport" {
					failure = "action_failed"
				}
				requireNoError(t, err)
				t.Cleanup(step.Close)
				requireNoError(t, x.Close())
				var actions []ProcedureAction
				for i := 0; i < 200; i++ {
					a, err := step.NextAction()
					requireNoError(t, err)
					actions = append(actions, a)
					switch a.Kind {
					case "finished", "failure":
						if suffix != "success" && (a.Kind != "failure" || a.Reason.Kind != failure) || suffix == "success" && (a.Kind != "finished" || len(reactions) != 0) {
							t.Fatalf("unexpected terminal action: %+v", a)
						}
						requireParityGolden(t, filepath.Join(root, "tests/golden/unified/cmis", "stepper."+procedure+"."+suffix+".json"), actions)
						step.Close()
						_, err = step.NextAction()
						requireKind(t, err, "invalid_request")
						return
					case "wait":
						elapsed := time.Duration(*a.MinNS)
						if procedure == "firmware" && elapsed == 6*time.Second {
							pages[37] = 0
						}
						if fail && procedure == "diagnostics" {
							elapsed--
						}
						requireNoError(t, step.ReportWait(elapsed))
					case "read", "write":
						r := a.Range
						if r.SlaveAddr != 0x50 || r.Bank != 0 {
							t.Fatalf("unexpected range: %+v", r)
						}
						at := int(r.Page)*256 + int(r.Offset)
						if a.Kind == "read" {
							requireNoError(t, step.ReportRead(pages[at:at+int(r.Len)], 0))
							continue
						}
						if int(r.Len) != len(a.Bytes) {
							t.Fatal("write length mismatch")
						}
						if suffix == "transport" {
							requireNoError(t, step.ReportFailure("scripted \x00I/O fault", 0))
							continue
						}
						copy(pages[at:], a.Bytes)
						if len(reactions) != 0 && reactions[0].trigger.at == at && bytes.Equal(reactions[0].trigger.data, a.Bytes) {
							for _, change := range reactions[0].sets {
								copy(pages[change.at:], change.data)
							}
							reactions = reactions[1:]
						}
						if fail && procedure == "application" && at == 16*256+143 {
							pages[17*256+202] = 0x20
						}
						requireNoError(t, step.ReportWrite(0))
					default:
						t.Fatalf("unknown action %q", a.Kind)
					}
				}
				t.Fatal("stepper did not terminate")
			})
		}
	}
}
