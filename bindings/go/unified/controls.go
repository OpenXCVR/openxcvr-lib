package unified

// ControlWrite is one caller-executed write at the exact transport coordinates.
type ControlWrite struct {
	SlaveAddr uint8    `json:"slave_addr"`
	Page      uint8    `json:"page"`
	Bank      uint8    `json:"bank"`
	Offset    uint8    `json:"offset"`
	Len       uint16   `json:"len"`
	Bytes     HexBytes `json:"bytes"`
}

// ControlConfirmation is a passive read with a masked expected value.
type ControlConfirmation struct {
	SlaveAddr uint8  `json:"slave_addr"`
	Page      uint8  `json:"page"`
	Bank      uint8  `json:"bank"`
	Offset    uint8  `json:"offset"`
	Len       uint16 `json:"len"`
	Mask      uint8  `json:"mask"`
	Expected  uint8  `json:"expected"`
}

// ControlPlan describes writes in execution order and subsequent passive reads.
// The caller alone executes them. The native plan is independent of the handle.
type ControlPlan struct {
	Area          string                `json:"area"`
	Concept       string                `json:"concept"`
	Standard      Standard              `json:"standard"`
	Writes        []ControlWrite        `json:"writes"`
	Confirmations []ControlConfirmation `json:"confirmations"`
	check         func([][]byte) (bool, error)
}

// Check compares one exact-length byte buffer per confirmation, in order,
// against the original plan and its acquisition evidence. It does not perform I/O.
func (p *ControlPlan) Check(readback [][]byte) (bool, error) {
	if p == nil || p.check == nil {
		return false, invalid("Check requires an acquired control plan")
	}
	return p.check(readback)
}

func (x *Xcvr) planControl(concept int32, lane *uint16, on bool) (*ControlPlan, error) {
	if !x.mu.TryLock() {
		return nil, invalid("overlapping call or callback re-entry")
	}
	defer x.mu.Unlock()
	if x.native == nil {
		return nil, invalid("Module is closed")
	}
	var selected uint16
	if lane != nil {
		selected = *lane
		if selected == 0 {
			return nil, invalid("Lane numbers start at one")
		}
	}
	return x.native.planControl(concept, selected, on)
}
