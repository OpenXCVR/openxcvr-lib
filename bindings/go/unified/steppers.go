package unified

import (
	"runtime"
	"sync"
	"time"
	"unicode/utf8"
)

// ProcedureRange is the exact caller-performed I/O footprint.
type ProcedureRange struct {
	SlaveAddr uint8  `json:"slave_addr"`
	Page      uint8  `json:"page"`
	Bank      uint8  `json:"bank"`
	Offset    uint8  `json:"offset"`
	Len       uint16 `json:"len"`
}

// ProcedureAction is read, write, wait, finished, or failure. Read and write
// carry Range; write adds Bytes. Wait bounds are inclusive; nil MaxNS means no
// upper bound. A terminal action carries Outcome or Reason, not an ABI error.
type ProcedureAction struct {
	Kind    string            `json:"kind"`
	Range   *ProcedureRange   `json:"range,omitempty"`
	Bytes   HexBytes          `json:"bytes,omitempty"`
	MinNS   *uint64           `json:"min_ns,omitempty"`
	MaxNS   *uint64           `json:"max_ns,omitempty"`
	Outcome *ProcedureOutcome `json:"outcome,omitempty"`
	Reason  *ProcedureFailure `json:"reason,omitempty"`
}

// ProcedureOutcome includes the standard and procedure-specific result.
type ProcedureOutcome struct {
	Standard     Standard                `json:"standard"`
	ImageBytes   *uint64                 `json:"image_bytes,omitempty"`
	Application  *uint8                  `json:"application,omitempty"`
	LaneMask     *uint8                  `json:"lane_mask,omitempty"`
	Measurements []DiagnosticMeasurement `json:"measurements,omitempty"`
}

// DiagnosticMeasurement carries a quantity or an exact decimal uint64 count.
type DiagnosticMeasurement struct {
	Concept         string   `json:"concept"`
	Lane            uint16   `json:"lane"`
	Quantity        *float64 `json:"quantity,omitempty"`
	Count           *string  `json:"count,omitempty"`
	PatternSyncLost *bool    `json:"pattern_sync_lost,omitempty"`
}

// ProcedureFailure names the stop and includes details when available.
type ProcedureFailure struct {
	Kind     string  `json:"kind"`
	Message  *string `json:"message,omitempty"`
	Subject  *string `json:"subject,omitempty"`
	Expected *uint64 `json:"expected,omitempty"`
	Actual   *uint64 `json:"actual,omitempty"`
	Opcode   *uint16 `json:"opcode,omitempty"`
	Status   *uint8  `json:"status,omitempty"`
	Page     *uint8  `json:"page,omitempty"`
	Lane     *uint8  `json:"lane,omitempty"`
	Index    *uint8  `json:"index,omitempty"`
	State    *uint8  `json:"state,omitempty"`
}

type procedureBackend interface {
	next() (ProcedureAction, error)
	report(kind int32, data []byte, elapsed time.Duration) error
	close()
}

type procedureOwner struct {
	mu     sync.Mutex
	native procedureBackend
}

// Procedure is independent of its originating handle. The caller executes its
// actions and supplies elapsed time and results. Call Close to release it.
// The caller must serialize the entire next/execute/report sequence.
type Procedure struct{ owner *procedureOwner }

func (p *Procedure) use(f func(procedureBackend) error) error {
	if p == nil || p.owner == nil {
		return invalid("Procedure is closed")
	}
	o := p.owner
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.native == nil {
		return invalid("Procedure is closed")
	}
	return f(o.native)
}

// NextAction inspects the current action without advancing.
func (p *Procedure) NextAction() (action ProcedureAction, err error) {
	err = p.use(func(n procedureBackend) error {
		action, err = n.next()
		return err
	})
	return
}

const (
	procedureWritten int32 = 1 + iota
	procedureRead
	procedureWaited
	procedureFailed
)

func (p *Procedure) report(kind int32, data []byte, elapsed time.Duration) error {
	if elapsed < 0 {
		return invalid("Elapsed duration must not be negative")
	}
	return p.use(func(n procedureBackend) error { return n.report(kind, data, elapsed) })
}

// ReportWrite reports a completed write.
func (p *Procedure) ReportWrite(elapsed time.Duration) error {
	return p.report(procedureWritten, nil, elapsed)
}

// ReportRead supplies the bytes read by the caller.
func (p *Procedure) ReportRead(data []byte, elapsed time.Duration) error {
	return p.report(procedureRead, data, elapsed)
}

// ReportWait supplies the actual elapsed wait duration.
func (p *Procedure) ReportWait(elapsed time.Duration) error {
	return p.report(procedureWaited, nil, elapsed)
}

// ReportFailure reports that the caller could not or chose not to execute an action.
func (p *Procedure) ReportFailure(message string, elapsed time.Duration) error {
	if !utf8.ValidString(message) {
		return invalid("Failure message is not UTF-8")
	}
	return p.report(procedureFailed, []byte(message), elapsed)
}

func (o *procedureOwner) close() {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.native != nil {
		o.native.close()
		o.native = nil
	}
}

// Close releases the native procedure without issuing any I/O.
func (p *Procedure) Close() {
	if p != nil && p.owner != nil {
		p.owner.close()
	}
}

// PlanFirmwareUpdate plans an external update. The caller must independently
// accept the new firmware's operation before performing its Commit action.
func (x *Xcvr) PlanFirmwareUpdate(image []byte) (*Procedure, error) {
	return x.beginProcedure("firmware_update", image, 0, nil)
}

// PlanSelectApplication plans a classic AppSel for contiguous one-based lanes.
func (x *Xcvr) PlanSelectApplication(application uint8, lanes []uint16) (*Procedure, error) {
	return x.beginProcedure("select_application", nil, application, lanes)
}

// PlanDiagnostics plans acquisition on distinct one-based lanes. The caller
// owns the selectors and must keep exclusive custody during this procedure.
func (x *Xcvr) PlanDiagnostics(lanes []uint16) (*Procedure, error) {
	return x.beginProcedure("diagnostics", nil, 0, lanes)
}

func (x *Xcvr) beginProcedure(name string, image []byte, application uint8, lanes []uint16) (*Procedure, error) {
	if !x.mu.TryLock() {
		return nil, invalid("overlapping call or callback re-entry")
	}
	defer x.mu.Unlock()
	if x.native == nil {
		return nil, invalid("Module is closed")
	}
	native, err := x.native.beginProcedure(name, image, application, lanes)
	if err != nil {
		return nil, err
	}
	o := &procedureOwner{native: native}
	runtime.SetFinalizer(o, (*procedureOwner).close)
	return &Procedure{owner: o}, nil
}
