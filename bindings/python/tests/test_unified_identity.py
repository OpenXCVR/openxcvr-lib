"""Unified wrapper: independent family oracles and canonical byte parity.

Reported revisions come from the capture, not the family golden's metadata:
SFP A0h[94]=3 (10.2); QSFP lower[1]=7 (2.5); OSFP lower[1]=0x53 (5.3).
See bindings/c/tests/unified_identity.c for the same independent oracle.

The `library` fixture is not autouse: the pure-Python oracles (canonical JSON,
kind conversions) and `test_import_and_old_decoder_without_native` must run on a
machine with no native build at all. Every test that opens a handle requests the
fixture, so a missing cdylib still fails closed with the build instruction.
"""
from __future__ import annotations

import copy
import ctypes.util
from dataclasses import FrozenInstanceError
import gc
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
import weakref

import pytest

from openxcvr import unified as u
from openxcvr._generated import unified_types as t

ROOT = Path(__file__).resolve().parents[3]
STEMS = (
    "sff-8472/finisar-ftlx8571d3bcl-mup0wb0",
    "sff-8636/finisar-ftlc9551repm-100g-sr4",
    "cmis/fboss-cmis-5-3-osfp-800g-zr",
)
REVISIONS = ((3, "10.2"), (7, "2.5"), (0x53, "5.3"))
LIBRARY_NAME = {"darwin": "libopenxcvr_unified.dylib", "win32": "openxcvr_unified.dll"}.get(
    sys.platform, "libopenxcvr_unified.so")


@pytest.fixture
def built_library():
    path = Path(os.environ.get("OPENXCVR_UNIFIED_LIBRARY") or
                Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release" / LIBRARY_NAME)
    assert path.is_file(), (
        "Build the required library: cargo build -p openxcvr-unified --release; "
        "set OPENXCVR_UNIFIED_LIBRARY to its path"
    )
    return path.resolve()


@pytest.fixture
def library(monkeypatch, built_library):
    monkeypatch.setenv("OPENXCVR_UNIFIED_LIBRARY", str(built_library))


def fixture_path(stem):
    return ROOT / "tests/fixtures" / stem


def image(stem):
    path = fixture_path(stem)
    if stem.startswith("sff-8472/"):
        return path.with_suffix(".a0h.bin").read_bytes()
    return (path.with_suffix(".lower.bin").read_bytes() +
            path.with_suffix(".page-00h.bin").read_bytes())


class Transport:
    def __init__(self, data):
        self.data = data
        self.action = None
        self.writes = 0

    def read(self, addr, page, bank, offset, length):
        assert page == bank == 0
        if self.action:
            self.action()
        return self.data[offset:offset + length]

    def write(self, *args):
        self.writes += 1
        raise AssertionError("Read operations must never write")


def test_package_exports_unified_without_loading_native(tmp_path):
    """`import openxcvr` exposes `unified` and still does not load native code."""
    env = dict(os.environ, OPENXCVR_UNIFIED_LIBRARY=str(tmp_path / "missing.so"))
    program = '''
import ctypes
original = ctypes.CDLL
def forbidden(*args, **kwargs):
    raise AssertionError("native code loaded before opening")
ctypes.CDLL = forbidden
import openxcvr
assert hasattr(openxcvr, "unified")
assert openxcvr.unified is not None
assert "unified" in openxcvr.__all__
assert hasattr(openxcvr.unified, "Xcvr")
assert hasattr(openxcvr.unified, "open_path")
ctypes.CDLL = original
try:
    openxcvr.unified.open_bytes(b"")
except openxcvr.unified.LibraryNotFoundError as error:
    assert "cargo build -p openxcvr-unified --release" in str(error)
else:
    raise AssertionError("missing library did not fail")
'''
    result = subprocess.run([sys.executable, "-c", program],
                            env=env, capture_output=True, text=True)
    assert result.returncode == 0, result.stdout + result.stderr


def test_import_and_old_decoder_without_native(tmp_path):
    env = dict(os.environ, OPENXCVR_UNIFIED_LIBRARY=str(tmp_path / "missing.so"))
    program = '''
import ctypes
import sys
from pathlib import Path
# Even a native load attempt during import or old decoding is a failure.
original = ctypes.CDLL
def forbidden(*args, **kwargs):
    raise AssertionError("native code loaded before opening")
ctypes.CDLL = forbidden
import openxcvr
import openxcvr.unified as unified
path = Path(sys.argv[1])
result = openxcvr.decode_sff8472({'a0h': path.with_suffix('.a0h.bin').read_bytes(),
                                   'a2h': path.with_suffix('.a2h.bin').read_bytes()})
assert result['identity']['vendor_name'] == 'FINISAR CORP.'
ctypes.CDLL = original
try:
    unified.open_path(path)
except unified.LibraryNotFoundError as error:
    assert 'cargo build -p openxcvr-unified --release' in str(error)
    assert 'OPENXCVR_UNIFIED_LIBRARY' in str(error)
    assert 'missing.so' in str(error)
    assert '-DOPENXCVR_C_RICH=ON' in str(error)
else:
    raise AssertionError('missing library did not fail')
'''
    result = subprocess.run([sys.executable, "-c", program, str(fixture_path(STEMS[0]))],
                            env=env, capture_output=True, text=True)
    assert result.returncode == 0, result.stdout + result.stderr


@pytest.mark.skipif(sys.platform in ("darwin", "win32"), reason="find_library is used on other Unix hosts")
def test_find_library_fallback(monkeypatch, built_library, tmp_path):
    monkeypatch.setattr(u, "_LIBRARIES", {})
    monkeypatch.delenv("OPENXCVR_UNIFIED_LIBRARY", raising=False)
    monkeypatch.setattr(u, "__file__", str(tmp_path / "unified.py"))
    monkeypatch.setattr(ctypes.util, "find_library", lambda name: None)
    with pytest.raises(u.LibraryNotFoundError, match="cargo build"):
        u.open_bytes(b"")
    lookups = []

    def find_library(name):
        lookups.append(name)
        return str(built_library)

    monkeypatch.setattr(ctypes.util, "find_library", find_library)
    data = image(STEMS[0])
    with u.open_bytes(data) as first, u.open_bytes(data) as second:
        assert first.standard().family == "sff-8472"
        assert first._lib is second._lib
    assert lookups == ["openxcvr_unified"]


def test_open_bytes_caches_library_by_environment(monkeypatch, tmp_path, library):
    original = Path(os.environ["OPENXCVR_UNIFIED_LIBRARY"])
    alternate = tmp_path / original.name
    data = image(STEMS[0])
    with u.open_bytes(data) as first, u.open_bytes(data) as second:
        assert first._lib is second._lib

    monkeypatch.setenv("OPENXCVR_UNIFIED_LIBRARY", str(alternate))
    with pytest.raises(u.LibraryNotFoundError, match=original.name):
        u.open_bytes(data)
    # The same key must be retried after the missing library becomes available.
    shutil.copyfile(original, alternate)
    with u.open_bytes(data) as third, u.open_bytes(data) as fourth:
        assert third._lib is fourth._lib
        assert third._lib is not first._lib

    monkeypatch.setenv("OPENXCVR_UNIFIED_LIBRARY", str(original))
    with u.open_bytes(data) as reopened:
        assert reopened._lib is first._lib


@pytest.mark.parametrize("case", (
    "installed", "explicit", "invalid", "unusable", "empty", "loader", "missing", "cwd",
    pytest.param("dyld-redirect", marks=pytest.mark.skipif(sys.platform != "darwin", reason="requires dyld")),
))
def test_installed_native_discovery(case, built_library, tmp_path):
    install = tmp_path / "site-packages"
    package = install / "openxcvr"
    shutil.copytree(Path(u.__file__).parent, package,
                    ignore=shutil.ignore_patterns("_native", "__pycache__"))
    cwd = tmp_path / "cwd"
    cwd.mkdir()
    name = LIBRARY_NAME
    env = os.environ.copy()
    for key in ("OPENXCVR_UNIFIED_LIBRARY", "LD_LIBRARY_PATH", "LD_PRELOAD", "LD_AUDIT",
                "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH", "DYLD_INSERT_LIBRARIES", "DYLD_IMAGE_SUFFIX"):
        env.pop(key, None)
    expected_error = ""
    retry_library = built_library
    if case in ("installed", "invalid", "unusable", "empty", "dyld-redirect"):
        native = package / "_native"
        native.mkdir()
        shutil.copyfile(built_library, native / name)
    if case == "explicit":
        env["OPENXCVR_UNIFIED_LIBRARY"] = str(built_library)
    elif case == "invalid":
        env["OPENXCVR_UNIFIED_LIBRARY"] = str(tmp_path / "absent" / name)
        expected_error = env["OPENXCVR_UNIFIED_LIBRARY"]
    elif case in ("unusable", "dyld-redirect"):
        bad = tmp_path / name
        bad.write_text("not a shared library")
        env["OPENXCVR_UNIFIED_LIBRARY"] = str(bad)
        expected_error = str(bad)
        if case == "dyld-redirect":
            env["DYLD_LIBRARY_PATH"] = str(native)
            retry_library = native / name
            expected_error = "dyld mapped a different library"
    elif case == "empty":
        env["OPENXCVR_UNIFIED_LIBRARY"] = ""
        expected_error = "empty value"
    elif case == "loader":
        loader = tmp_path / "loader"
        loader.mkdir()
        shutil.copyfile(built_library, loader / name)
        if sys.platform == "win32":
            env["PATH"] = str(loader) + os.pathsep + env.get("PATH", "")
        else:
            env["DYLD_LIBRARY_PATH" if sys.platform == "darwin" else "LD_LIBRARY_PATH"] = str(loader)
    elif case in ("missing", "cwd"):
        if case == "cwd":
            shutil.copyfile(built_library, cwd / name)
        expected_error = name

    program = '''
import os
import sys
sys.path.insert(0, sys.argv[1])
from openxcvr import unified as u
expected_error = sys.argv[3]
if expected_error:
    try:
        u.open_path(sys.argv[2])
    except u.LibraryNotFoundError as error:
        assert expected_error in str(error), error
        assert 'OPENXCVR_UNIFIED_LIBRARY' in str(error), error
        assert 'cargo build -p openxcvr-unified --release' in str(error), error
    else:
        raise AssertionError('unexpected native open success')
    # A failed Python open can be retried in the same process.
    os.environ['OPENXCVR_UNIFIED_LIBRARY'] = sys.argv[4]
with u.open_path(sys.argv[2]) as handle:
    assert handle.identity().vendor_name == 'FINISAR CORP.'
'''
    result = subprocess.run([sys.executable, "-I", "-B", "-c", program, str(install),
                             str(fixture_path(STEMS[0])), expected_error, str(retry_library)],
                            cwd=cwd, env=env, capture_output=True, text=True, timeout=15)
    assert result.returncode == 0, result.stdout + result.stderr


@pytest.mark.parametrize("stem,revision", zip(STEMS, REVISIONS))
@pytest.mark.parametrize("source", ("path", "bytes"))
def test_family_goldens(stem, revision, source, library):
    golden = json.loads((ROOT / "tests/golden" / (stem + ".json")).read_text())
    independent = golden["identity"]
    handle = u.open_path(fixture_path(stem)) if source == "path" else u.open_bytes(image(stem))
    with handle:
        standard, identity = handle.standard(), handle.identity()
        assert standard == identity.standard
        assert standard.family == stem.split("/")[0]
        assert (standard.reported_revision, standard.decoded_revision) == revision
        assert standard.assumed is False
        for field, key in (("vendor_name", "vendor_name"), ("vendor_oui", "vendor_oui"),
                           ("part_number", "vendor_pn"), ("serial_number", "vendor_sn")):
            assert getattr(identity, field) == independent[key]
        # The SFP family golden omits vendor_rev. Its bytes 56..59 independently
        # contain 'A   ', as recorded in the C oracle.
        assert identity.hardware_revision == independent.get("vendor_rev", "A")
        assert identity.form_factor.name == golden["module"]["identifier"]["name"]
        assert identity.form_factor.unified == golden["module"]["identifier"]["name"]
        date = independent["date_code"]
        assert identity.date_code == t.DateCode(2000 + int(date[:2]), int(date[2:4]), int(date[4:6]))
        assert identity.date_code.lot is None and identity.clei is None
        assert handle.get("vendor_name").value == independent["vendor_name"]
        cap = handle.supports("vendor_name")
        assert cap == t.Capability("vendor_name", True)
        caps = handle.capabilities()
        assert cap in caps.capabilities
        assert len(caps.capabilities) == len(t.CONCEPT_CODES)
        with pytest.raises(FrozenInstanceError):
            identity.vendor_name = "mutated"
        assert not hasattr(identity, "__dict__")


@pytest.mark.parametrize("stem", STEMS)
def test_round_trip(stem, library):
    with u.open_path(fixture_path(stem)) as handle:
        for result, entry in ((handle.identity(), "read_identity_json"),
                              (handle.capabilities(), "list_capabilities_json"),
                              (handle.standard(), "get_standard_json"),
                              (handle.get("vendor_name"), "get_value_json")):
            args = (t.CONCEPT_CODES["vendor_name"],) if entry == "get_value_json" else ()
            raw = handle._raw(entry, *args)
            assert u.canonical_json(result.to_json()) == raw
            assert type(result).from_json(json.loads(raw)) == result


@pytest.mark.parametrize("partial, assumed", [(False, False), (True, False), (False, True)])
def test_named_date_code(partial, assumed, library):
    data = image(STEMS[2])
    if partial:
        data = data[:187]  # halfway through day; lot is not supplied
    if assumed:
        data = data[:1] + b"\x5f" + data[2:]
    with u.open_bytes(data, assume_nearest_revision=assumed) as handle:
        expected = t.Value(
            "date_code", t.Standard("cmis", 0x5F if assumed else 0x53,
                                    "5.4" if assumed else "5.3", assumed),
            t.DateCode(2025, 3, None if partial else 31),
        )
        result = handle.get("date_code")
        assert result == expected
        raw = handle._raw("get_value_json", t.CONCEPT_CODES["date_code"])
        assert u.canonical_json(result.to_json()) == raw


def test_strict_decoding(library):
    with u.open_bytes(image(STEMS[0])) as handle:
        obj = handle.identity().to_json()
        for mutate in (
            lambda v: v.update(extra=1),
            lambda v: v["values"].update(extra=1),
            lambda v: v["values"].update(vendor_name=123),
            lambda v: v["values"].update(vendor_name=None),
            lambda v: v["values"]["date_code"].update(year=True),
            lambda v: v["values"]["date_code"].update(extra="x"),
            lambda v: v["standard"].update(assumed=1),
            lambda v: v["values"]["form_factor"].update(unified="unknown"),
        ):
            bad = copy.deepcopy(obj)
            mutate(bad)
            with pytest.raises(ValueError):
                t.Identity.from_json(bad)
        for name in ("misspelled", None, []):
            with pytest.raises(u.XcvrError) as error:
                handle.get(name)
            assert error.value.kind == "invalid_request"
    data = bytearray(image(STEMS[2]))
    data[182] = ord("X")  # malformed date_code.year in CMIS 5.3
    with u.open_bytes(bytes(data)) as handle, pytest.raises(u.XcvrError) as error:
        handle.get("date_code")
    assert error.value.kind == "invalid_data"
    assert error.value.subject == "date_code.year"
    assert error.value.message
    with pytest.raises(u.XcvrError) as error:
        u.open_path(fixture_path("missing-unified-python"))
    assert error.value.kind == "invalid_request"


def test_generic_kind_conversions():
    # Exercise the generated runtime's future-area kinds without inventing
    # concepts/codes outside the vocabulary.
    assert t._decode(1, float) == 1.0
    assert type(t._decode(1, float)) is float
    assert t._decode([1, 2], ("list", float)) == (1.0, 2.0)
    lanes = t._decode([{"lane": 2, "value": 1}], ("lanes", float))
    assert lanes == (t.Lane(2, 1.0),)
    assert t._encode(lanes) == [{"lane": 2, "value": 1.0}]
    for obj in ({"no_power": True}, {"dbm": 0}, {"dbm": -2.5}):
        assert t.Dbm.from_json(obj).to_json() == obj
    for obj in ({"no_power": False}, {"dbm": None}, {"dbm": 0, "extra": 1}):
        with pytest.raises(ValueError):
            t.Dbm.from_json(obj)
    for obj, spec in ((True, int), (False, float), ("1", float), (float("inf"), float),
                      (-1, int), ({}, ("list", str))):
        with pytest.raises(ValueError):
            t._decode(obj, spec)


@pytest.mark.parametrize("stem", STEMS)
def test_transport_identity_and_lifetime(stem, library):
    transport = Transport(image(stem))
    ref = weakref.ref(transport)
    handle = u.open_transport(transport)
    with u.open_bytes(image(stem)) as expected:
        assert handle.identity() == expected.identity()
    assert transport.writes == 0
    del transport
    gc.collect()
    assert ref() is not None
    handle.close()
    handle.close()
    gc.collect()
    assert ref() is None
    with pytest.raises(u.XcvrError) as error:
        handle.standard()
    assert error.value.kind == "invalid_request"


def test_finalizer_retains_callbacks_until_close(library):
    transport = Transport(image(STEMS[0]))
    handle = u.open_transport(transport)
    finalizer = handle._finalizer
    ref = weakref.ref(transport)
    del transport, handle
    gc.collect()
    assert not finalizer.alive
    assert ref() is None


@pytest.mark.parametrize("error_type", (ValueError, KeyError))
def test_transport_exception_adapter(error_type, library):
    sentinel = error_type("python transport sentinel")
    def fail():
        raise sentinel
    transport = Transport(image(STEMS[0]))
    transport.action = fail
    with pytest.raises(u.XcvrError) as error:
        u.open_transport(transport)
    assert error.value.kind == "transport"
    assert error.value.__cause__ is sentinel
    # Also exercise the same adapter during an operation after a healthy open.
    transport.action = None
    with u.open_transport(transport) as handle:
        transport.action = fail
        with pytest.raises(u.XcvrError) as error:
            handle.identity()
        assert error.value.kind == "transport"
        assert error.value.__cause__ is sentinel
        transport.action = None
        assert handle.identity().vendor_name == "FINISAR CORP."


@pytest.mark.parametrize("error_type", (KeyboardInterrupt, SystemExit))
def test_transport_interrupts_propagate_unchanged(error_type, library):
    # The adapter still catches them (nothing may escape into ctypes), but
    # after the native call they are re-raised as themselves, never as a
    # library error that `except XcvrError` would swallow.
    sentinel = error_type("python transport interrupt")
    def fail():
        raise sentinel
    transport = Transport(image(STEMS[0]))
    transport.action = fail
    with pytest.raises(error_type) as error:
        u.open_transport(transport)
    assert error.value is sentinel
    transport.action = None
    with u.open_transport(transport) as handle:
        transport.action = fail
        with pytest.raises(error_type) as error:
            handle.identity()
        assert error.value is sentinel
        transport.action = None
        assert handle.identity().vendor_name == "FINISAR CORP."


def test_transport_short_read(library):
    class Short:
        def read(self, *args):
            return b""
    with pytest.raises(u.XcvrError) as error:
        u.open_transport(Short())
    assert error.value.kind == "transport"
    assert isinstance(error.value.__cause__, ValueError)


def test_reentry_rejected_without_deadlock(library):
    # Use a bounded subprocess: a regression to Lock must fail, not hang pytest.
    program = '''
from openxcvr import unified as u
from tests.test_unified_identity import Transport, image, STEMS
transport = Transport(image(STEMS[0]))
with u.open_transport(transport) as handle:
    def reenter():
        handle.standard()
    transport.action = reenter
    try:
        handle.identity()
    except u.XcvrError as error:
        assert error.kind == 'transport'
        assert isinstance(error.__cause__, u.XcvrError)
        assert error.__cause__.kind == 'invalid_request'
        assert 're-entry' in error.__cause__.message
    else:
        raise AssertionError('recursive native call succeeded')
    transport.action = lambda: handle.close()
    try:
        handle.identity()
    except u.XcvrError as error:
        assert error.kind == 'transport'
        assert error.__cause__.kind == 'invalid_request'
    else:
        raise AssertionError('callback closed its busy handle')
    transport.action = None
    assert handle.identity().vendor_name == 'FINISAR CORP.'
'''
    result = subprocess.run([sys.executable, "-c", program], timeout=10,
                            capture_output=True, text=True)
    assert result.returncode == 0, result.stdout + result.stderr


def test_calls_serialized(library):
    with u.open_bytes(image(STEMS[0])) as handle:
        with ThreadPoolExecutor(max_workers=4) as pool:
            values = list(pool.map(lambda _: handle.identity().vendor_name, range(32)))
        assert values == ["FINISAR CORP."] * 32


# RFC 8785 Appendix B / ECMAScript vectors, copied as literals, not derived
# from the Rust encoder. Hex cases use the exact specified binary64 bits.
NUMBER_VECTORS = [
    (0.0, "0"), (-0.0, "0"), (1.0, "1"), (-1.0, "-1"), (0.1, "0.1"),
    (1e21, "1e+21"), (1e20, "100000000000000000000"), (1e-6, "0.000001"),
    (1e-7, "1e-7"), (123456789012345680000.0, "123456789012345680000"),
    (5e-324, "5e-324"), (1.7976931348623157e308, "1.7976931348623157e+308"),
    (0.000001234, "0.000001234"), (1.5e-10, "1.5e-10"),
    (struct.unpack(">d", bytes.fromhex("41b3de4355555555"))[0], "333333333.3333333"),
    (1e30, "1e+30"), (4.5, "4.5"), (2e-3, "0.002"), (1e-27, "1e-27"),
    (9007199254740992.0, "9007199254740992"), (-9007199254740992.0, "-9007199254740992"),
    (295147905179352830000.0, "295147905179352830000"),
    (9.999999999999997e22, "9.999999999999997e+22"), (1e23, "1e+23"),
    (1.0000000000000001e23, "1.0000000000000001e+23"),
    (999999999999999700000.0, "999999999999999700000"),
    (999999999999999900000.0, "999999999999999900000"),
    (9.999999999999997e-7, "9.999999999999997e-7"), (0.000001, "0.000001"),
    (333333333.3333332, "333333333.3333332"), (333333333.33333325, "333333333.33333325"),
    (333333333.3333334, "333333333.3333334"), (333333333.33333343, "333333333.33333343"),
    (-0.0000033333333333333333, "-0.0000033333333333333333"),
    (struct.unpack(">d", bytes.fromhex("43143ff3c1cb0959"))[0], "1424953923781206.2"),
]


@pytest.mark.parametrize("number,expected", NUMBER_VECTORS)
def test_canonical_numbers(number, expected):
    assert u.canonical_json(number) == expected


def test_canonical_strings_and_key_order():
    text = '"\\\b\t\n\f\r\x00\x0f\x1f\x7f/€😀'
    assert u.canonical_json(text) == '"\\"\\\\\\b\\t\\n\\f\\r\\u0000\\u000f\\u001f\x7f/€😀"'
    assert u.canonical_json({"דּ": 1, "😀": 2, "a": 3}) == '{"a":3,"😀":2,"דּ":1}'
    assert u.canonical_json([True, False, None, 12]) == '[true,false,null,12]'
    for obj in (float("nan"), float("inf"), -float("inf"), "\ud800", {1: "not a string"}):
        with pytest.raises(ValueError):
            u.canonical_json(obj)


@pytest.mark.parametrize("golden", sorted((ROOT / "tests/golden/unified").glob("*/*.health.json")),
                         ids=lambda p: str(p.relative_to(ROOT / "tests/golden/unified")))
def test_health_typed_canonical_golden(golden, library):
    family = golden.parent.name
    stem = golden.name.removesuffix(".health.json")
    path = fixture_path(f"{family}/{stem}")
    if family == "cmis":
        assume = False
    else:
        sfp = family == "sff-8472"
        assume = path.with_suffix(".a0h.bin" if sfp else ".lower.bin").read_bytes()[94 if sfp else 1] == 0
    with u.open_path(path, assume_nearest_revision=assume) as handle:
        try:
            health = handle.health()
        except u.XcvrError as error:
            assert error.kind == "unsupported"
            actual = {"kind": error.kind, "message": error.message, "subject": error.subject}
        else:
            assert isinstance(health, t.Health)
            actual = health.to_json()
    assert u.canonical_json(actual).encode() == golden.read_bytes()


def test_health_named_lane_record_and_member(library):
    with u.open_path(fixture_path(STEMS[2])) as handle:
        (row,) = handle.health().rx_power_dbm_health
        assert handle.get("rx_power_dbm_health").value == (row,)
        (bound,) = handle.get("rx_power_dbm_health.high_alarm").value
        assert bound.lane == row.lane and bound.value == row.value.high_alarm
        with pytest.raises(u.XcvrError) as error:
            handle.get("tec_current_ma_health")
        assert error.value.kind == "unsupported"
