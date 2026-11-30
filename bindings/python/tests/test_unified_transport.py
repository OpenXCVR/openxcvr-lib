import ctypes as C
from pathlib import Path
import sys

import pytest

from openxcvr import unified as u
from openxcvr import decode_sff8636

ROOT = Path(__file__).resolve().parents[3]
STEM = ROOT / 'tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved'


def test_open_options_and_named_reads():
    assert u._Options.acknowledge_startup_interrupt.offset == C.sizeof(C.c_size_t) + 1
    with u.open_path(STEM, acknowledge_startup_interrupt=True) as module:
        expected = Path(str(STEM) + '.lower.bin').read_bytes()
        assert module.field('cmis_revision').raw == expected[1:2]
        with pytest.raises(u.XcvrError, match='field_clearing') as error:
            module.field('module_state_changed_flag')
        assert error.value.kind == 'state_changing_read'
        with pytest.raises(u.XcvrError, match='raw_page_clearing'):
            module.raw_page(0, 'lower')
        assert module.raw_page_clearing(0, 'lower').bytes == expected
        assert any(x['page'] == 'lower' for x in module.family().left_out)
        pages = module.family_clearing().decoder_pages()
        assert pages['lower'] == expected
    with u.open_path(ROOT / 'tests/fixtures/sff-8636/synthetic-sff8636-rev2-12') as module:
        pages = module.family_clearing().decoder_pages()
        assert decode_sff8636(pages)['identity']['vendor_name'] == module.identity().vendor_name


@pytest.mark.skipif(sys.platform != 'linux', reason='Linux EEPROM file transport')
def test_live_eeprom_transport(tmp_path):
    a0 = (ROOT / 'tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin').read_bytes()
    path = tmp_path / 'eeprom'
    path.write_bytes(a0.ljust(512, b"\0"))
    with u.open_eeprom(path) as module, u.open_eeprom_transport(path) as transport:
        assert module.standard().family == 'sff-8472'
        with pytest.raises(u.XcvrError) as denied:
            module.raw_page(0, 'a0h')
        assert denied.value.kind == 'invalid_request'
        assert transport.read(0xa0, 0, 0, 94, 1) == a0[94:95]
        transport.write(0xa2, 0, 0, 42, b'\x12\x34')
        assert path.read_bytes()[298:300] == b'\x12\x34'
    with pytest.raises(u.XcvrError) as missing:
        u.open_i2c(tmp_path / 'no-adapter', acknowledge_startup_interrupt=True)
    assert missing.value.kind == 'transport'


@pytest.mark.parametrize('fixture,field,page', [
    ('cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved', 'module_state_changed_flag', 'lower'),
    ('sff-8636/synthetic-sff8636-rev2-12', 'data_not_ready', 'lower'),
    ('sff-8472/synthetic-sff8472-rev12-5', 'vendor_name', 'a2h'),
])
def test_low_level_canonical_parity(fixture, field, page):
    with u.open_path(ROOT / 'tests/fixtures' / fixture) as h:
        for method, args in [('field', (field,)), ('field_clearing', (field,)),
                             ('raw_page', (0, page)), ('raw_page_clearing', (0, page)),
                             ('family', ()), ('family_clearing', ())]:
            try:
                result = getattr(h, method)(*args).to_json()
            except u.XcvrError as error:
                result = {'kind': error.kind, 'message': error.message}
                if error.subject is not None:
                    result['subject'] = error.subject
            expected = ROOT / 'tests/golden/unified' / f'{fixture}.{method}.json'
            assert u.canonical_json(result).encode() == expected.read_bytes()


def test_options_marshalling_acknowledge_startup_interrupt():
    # _options is the marshalling helper _open passes to every native open,
    # including the i2c, eeprom and kmod opens.
    default = u._options(False, False)
    assert default.size == C.sizeof(u._Options)
    assert default.assume_nearest_revision is False
    assert default.acknowledge_startup_interrupt is False
    acknowledged = u._options(False, True)
    assert acknowledged.acknowledge_startup_interrupt is True
    assert acknowledged.assume_nearest_revision is False


def test_not_ready_error_json_decodes_to_not_ready_kind():
    # The native error-kind code for not_ready is 9; its JSON kind is not_ready.
    error = u._error(u._load_native_json('{"kind":"not_ready","message":"module is not ready"}'))
    assert error.kind == 'not_ready'


def test_live_transport_write_rejects_non_bytes_without_native_call():
    transport = object.__new__(u.LiveTransport)
    calls = []
    transport._io = lambda *args: calls.append(args)
    with pytest.raises(TypeError):
        transport.write(0xa0, 0, 0, 0, 1)
    assert calls == []
    transport.write(0xa0, 0, 0, 0, bytearray(b'\x12\x34'))
    transport.write(0xa0, 0, 0, 0, memoryview(b'\x56'))
    assert len(calls) == 2
    assert C.string_at(calls[0][5], calls[0][6]) == b'\x12\x34'
    assert C.string_at(calls[1][5], calls[1][6]) == b'\x56'


def test_labelled_bytes_and_clearing_callback_provenance():
    lower = Path(str(STEM) + '.lower.bin').read_bytes()
    page00 = Path(str(STEM) + '.page-00h.bin').read_bytes()
    with u.open_bytes({'lower': lower, 'page-00h': page00}, acknowledge_startup_interrupt=True) as h:
        assert h.identity().vendor_name
        assert h.raw_page_clearing(0, 'lower').bytes == lower

    class Recording:
        def __init__(self):
            self.reads = []
            self.writes = []
            self.failure = OSError('scripted read failure')

        def read(self, address, page, bank, offset, length):
            self.reads.append((offset, length))
            if offset == 8:
                raise self.failure
            return lower[offset:offset + length]

        def write(self, *args):
            self.writes.append(args)

    t = Recording()
    with u.open_transport(t, acknowledge_startup_interrupt=True) as h:
        t.reads.clear()
        with pytest.raises(u.XcvrError, match='field_clearing'):
            h.field('module_state_changed_flag')
        assert t.reads == []
        with pytest.raises(u.XcvrError, match='may have caused') as raised:
            h.field_clearing('module_state_changed_flag')
        assert raised.value.__cause__ is t.failure
        assert t.reads == [(1, 1), (8, 1)]
        assert t.writes == []
