"""Caller-driven page image; the goldens contain actions, not module responses."""
import pytest

from openxcvr import unified as u
from .test_unified_parity import FIXTURES, GOLDEN, library  # noqa: F401


class Module:
    def __init__(self, procedure):
        self.pages = bytearray(256 * 256)
        self.reactions = []
        sets = None
        for line in (FIXTURES / "unified-steppers" / f"{procedure}.script").read_text().splitlines():
            op, page, offset, data = line.split()
            at, data = int(page) * 256 + int(offset), bytes.fromhex(data)
            if op == "on":
                sets = []
                self.reactions.append((at, data, sets))
            else:
                assert op == "set"
                if sets is None:
                    self.store(at, data)
                else:
                    sets.append((at, data))

    def store(self, at, data):
        self.pages[at:at + len(data)] = data

    def write(self, at, data):
        self.store(at, data)
        if self.reactions and self.reactions[0][:2] == (at, data):
            for target, value in self.reactions.pop(0)[2]:
                self.store(target, value)


@pytest.mark.parametrize("procedure,suffix,failure", [
    ("firmware", "success", None), ("firmware", "failure", "mailbox_busy"),
    ("application", "success", None), ("application", "failure", "configuration_failed"),
    ("diagnostics", "success", None), ("diagnostics", "failure", "wait_out_of_bounds"),
    ("diagnostics", "transport", "action_failed"),
])
def test_unified_stepper(library, procedure, suffix, failure):
    fail = suffix == "failure"
    module = Module(procedure)
    with u.open_bytes(bytes(module.pages[:256])) as handle:
        if procedure == "firmware":
            step = handle.plan_firmware_update(bytes(range(16)))
            if fail:
                module.pages[37] = 0x81
        elif procedure == "application":
            step = handle.plan_select_application(1, [2, 3])
        else:
            step = handle.plan_diagnostics([1])
    # The native stepper doesn't retain the open handle or its transport.
    actions = []
    with step:
        for _ in range(200):
            action = step.next_action()
            actions.append(action)
            if action["kind"] in ("finished", "failure"):
                assert step.next_action() == action
                assert action["kind"] == ("failure" if failure else "finished")
                if failure:
                    assert action["reason"]["kind"] == failure
                else:
                    assert not module.reactions
                break
            if action["kind"] == "wait":
                elapsed = action["min_ns"] - (fail and procedure == "diagnostics")
                if procedure == "firmware" and elapsed == 6_000_000_000:
                    module.pages[37] = 0
                step.report_wait(elapsed)
                continue
            r = action["range"]
            assert (r["slave_addr"], r["bank"]) == (0x50, 0)
            at = r["page"] * 256 + r["offset"]
            if action["kind"] == "read":
                step.report_read(bytes(module.pages[at:at + r["len"]]), 0)
            else:
                assert action["kind"] == "write"
                data = bytes.fromhex(action["bytes"])
                assert len(data) == r["len"]
                if suffix == "transport":
                    step.report_failure("scripted \0I/O fault", 0)
                    continue
                module.write(at, data)
                if fail and procedure == "application" and at == 16 * 256 + 143:
                    module.pages[17 * 256 + 202] = 0x20
                step.report_write(0)
        else:
            pytest.fail("stepper did not terminate")
    with pytest.raises(u.XcvrError, match="closed"):
        step.next_action()
    assert u.canonical_json(actions) == (GOLDEN / "cmis" / f"stepper.{procedure}.{suffix}.json").read_text()
