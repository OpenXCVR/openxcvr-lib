import pytest

from openxcvr.unified import XcvrError, canonical_json, open_transport
from .conftest import GOLDEN_ROOT


class Module:
    def __init__(self, family):
        self.writes = 0
        self.pages = {
            'cmis': {(0x50, 0, 0): {0: 0x18, 1: 0x53, 3: 6, 26: 0x70},
                     (0x50, 1, 0): {142: 1, 155: 2},
                     (0x50, 0x10, 0): {130: 5}, (0x50, 0x10, 1): {130: 8}},
            'sff-8636': {(0x50, 0, 0): {0: 0x11, 1: 0x0a, 86: 0xa5, 93: 3, 195: 0x10, 221: 1}},
            'sff-8472': {(0x50, 0, 0): {0: 3}, (0xa0, 0, 0): {92: 0x40, 93: 0x40, 94: 0x0a},
                         (0xa2, 0, 0): {110: 0x98}},
        }[family]

    def read(self, address, page, bank, offset, length):
        window = self.pages[address, page, bank]
        return bytes(window.get(i, 0) for i in range(offset, offset + length))

    def write(self, *_):
        self.writes += 1
        raise AssertionError('Planning must not write')


@pytest.mark.parametrize('family', ['cmis', 'sff-8636', 'sff-8472'])
def test_control_goldens(family):
    module = Module(family)
    with open_transport(module) as handle:
        cases = [
            ('tx_disable', lambda: handle.plan_tx_disable(2 if family == 'sff-8636' else None, True),
             {'cmis': [b'\xff', b'\xff'], 'sff-8636': [b'\xa7'], 'sff-8472': [b'\xd8']}[family]),
            ('low_power', lambda: handle.plan_low_power(False),
             {'cmis': [b'\x60'], 'sff-8636': [b'\x01']}.get(family)),
            ('reset', lambda: handle.plan_reset(), {'cmis': [b'\x40', b'\x06'], 'sff-8636': [b'\x00']}.get(family)),
        ]
        for name, call, correct in cases:
            golden = GOLDEN_ROOT / 'unified' / family / f'control.{name}.json'
            if correct is None:
                with pytest.raises(XcvrError) as caught:
                    call()
                error = caught.value
                actual = {'kind': error.kind, 'subject': error.subject, 'message': error.message}
            else:
                plan = call()
                actual = plan.to_json()
                unchanged = [module.read(c.slave_addr, c.page, c.bank, c.offset, c.len)
                             for c in plan.confirmations]
                assert plan.check(correct)
                assert not plan.check(unchanged)
                assert not plan.check([])
                assert not plan.check([correct[0] + b'\x00', *correct[1:]])
                assert not plan.check([*correct, b'\x00'])
            assert canonical_json(actual) == golden.read_text()
        if family == 'sff-8636':
            satisfied = handle.plan_tx_disable(1, True)
    if family == 'sff-8636':
        assert not satisfied.check([b'\xa5'])  # Still works after the handle closes.
    assert module.writes == 0
