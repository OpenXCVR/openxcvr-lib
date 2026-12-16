"""Unified module API. Native code is loaded only by an open operation.

Set OPENXCVR_UNIFIED_LIBRARY to select a specific library. Otherwise, look
in the package's _native directory, then use platform library discovery.
Libraries must export openxcvr_unified_abi_version() returning the expected
ABI version; libraries missing the handshake or reporting an incompatible
version are rejected.
"""
from __future__ import annotations

from dataclasses import asdict, dataclass
import ctypes as C
import json
import math
import os
from pathlib import Path
import sys
import threading
import weakref
from collections.abc import Mapping

from ._generated.unified_types import (
    AREA_CALLS, AREA_TYPES, CONCEPT_CODES, Capabilities, ControlMethods, Health, Identity, Media,
    Readings, Standard, Status, Value, _node, _object,
)


EXPECTED_ABI_VERSION = 1
_SUMMARY_AREAS = ("identity", "media", "readings", "health", "status")


@dataclass(frozen=True, slots=True)
class Summary:
    """Available passive areas, with the same provenance as the open."""

    standard: Standard
    identity: Identity | None = None
    media: Media | None = None
    readings: Readings | None = None
    health: Health | None = None
    status: Status | None = None

    @classmethod
    def from_json(cls, obj):
        obj = _object(_node(obj), ("standard",), _SUMMARY_AREAS)
        return cls(Standard.from_value(obj["standard"]), **{
            name: AREA_TYPES[name].from_value(obj[name])
            for name in _SUMMARY_AREAS if name in obj
        })

    def __post_init__(self):
        for name in _SUMMARY_AREAS:
            area = getattr(self, name)
            if area is not None and area.standard != self.standard:
                raise ValueError(f"Summary {name} uses a different standard")

    def to_json(self):
        result = {"standard": self.standard.to_json()}
        for name in _SUMMARY_AREAS:
            area = getattr(self, name)
            if area is not None:
                result[name] = area.to_json()
        return result


@dataclass(frozen=True, slots=True)
class FieldReading:
    standard: Standard
    name: str
    lane: int | None
    value: dict
    unit: str | None
    location: dict
    raw: bytes

    @classmethod
    def from_json(cls, obj):
        obj = dict(_object(_node(obj), ("standard", "name", "lane", "value", "unit", "location", "raw")))
        obj["standard"] = Standard.from_value(obj["standard"])
        obj["raw"] = bytes.fromhex(obj["raw"])
        if obj["value"]["kind"] == "bytes":
            obj["value"] = {"kind": "bytes", "value": bytes.fromhex(obj["value"]["value"])}
        return cls(**obj)

    def to_json(self):
        obj = asdict(self)
        obj["raw"] = self.raw.hex()
        if self.value["kind"] == "bytes":
            obj["value"]["value"] = self.value["value"].hex()
        return obj


@dataclass(frozen=True, slots=True)
class RawPage:
    standard: Standard
    bank: int
    page: str
    offset: int
    bytes: bytes
    write_only: list[dict]
    effects: list[str]

    @classmethod
    def from_json(cls, obj):
        obj = dict(_object(_node(obj), ("standard", "bank", "page", "offset", "bytes", "write_only", "effects")))
        obj["standard"] = Standard.from_value(obj["standard"])
        obj["bytes"] = bytes.fromhex(obj["bytes"])
        return cls(**obj)

    def to_json(self):
        return {**asdict(self), "bytes": self.bytes.hex()}


@dataclass(frozen=True, slots=True)
class PageSet:
    standard: Standard
    pages: list[RawPage]
    left_out: list[dict]
    absent: list[dict]
    unresolved: list[dict]

    @classmethod
    def from_json(cls, obj):
        obj = dict(_object(_node(obj), ("standard", "pages", "left_out", "absent", "unresolved")))
        obj["standard"] = Standard.from_value(obj["standard"])
        obj["pages"] = [RawPage.from_json(page) for page in obj["pages"]]
        return cls(**obj)

    def to_json(self):
        return {"standard": self.standard.to_json(), "pages": [page.to_json() for page in self.pages],
                "left_out": self.left_out, "absent": self.absent, "unresolved": self.unresolved}

    def decoder_pages(self):
        """Labels and bytes accepted by the existing family decoder, without padding.

        Existing decoders use bank zero. A decoder requiring a withheld page
        still cannot run.
        """
        from ._common import _CmisKeySet, _SFF8636_KEY_SET, _SFF8472_KEY_SET
        accepted = {"cmis": _CmisKeySet, "sff-8636": _SFF8636_KEY_SET,
                    "sff-8472": _SFF8472_KEY_SET}[self.standard.family]
        pages = {}
        for page in self.pages:
            label = page.page.removeprefix("page-")
            if page.bank == 0 and label in accepted:
                pages[label] = page.bytes
        return pages


@dataclass(frozen=True, slots=True)
class ControlWrite:
    slave_addr: int
    page: int
    bank: int
    offset: int
    len: int
    bytes: bytes


@dataclass(frozen=True, slots=True)
class ControlConfirmation:
    slave_addr: int
    page: int
    bank: int
    offset: int
    len: int
    mask: int
    expected: int


class _PlanOwner:
    def __init__(self, lib, pointer):
        self.lib, self.pointer = lib, pointer
        self.finalizer = weakref.finalize(self, lib.openxcvr_unified_control_plan_free, pointer)


class ControlPlan:
    """Ordered writes and confirmation reads. The caller alone executes them."""

    def __init__(self, owner, data):
        self._owner = owner
        obj = _object(_load_native_json(data), ("area", "concept", "standard", "writes", "confirmations"))
        self.area, self.concept = obj["area"], obj["concept"]
        self.standard = Standard.from_value(obj["standard"])
        self.writes = tuple(ControlWrite(**(w | {"bytes": bytes.fromhex(w["bytes"])})) for w in obj["writes"])
        self.confirmations = tuple(ControlConfirmation(**c) for c in obj["confirmations"])

    def to_json(self):
        return {"area": self.area, "concept": self.concept, "standard": self.standard.to_json(),
                "writes": [asdict(w) | {"bytes": w.bytes.hex()} for w in self.writes],
                "confirmations": [asdict(c) for c in self.confirmations]}

    def check(self, readback):
        """Check one byte buffer per confirmation, in order, without I/O."""
        parts = tuple(readback)
        if any(not isinstance(part, bytes) for part in parts):
            raise _invalid("Readback must contain byte strings.")
        spans = (_Bytes * len(parts))(*(_Bytes(C.cast(C.c_char_p(b), C.c_void_p), len(b)) for b in parts))
        owner = self._owner
        confirmed, err = C.c_bool(), C.c_void_p()
        status = owner.lib.openxcvr_unified_control_plan_check(
            owner.pointer, spans, len(parts), C.byref(confirmed), C.byref(err))
        _check(owner.lib, status, err)
        return confirmed.value


class LibraryNotFoundError(OSError):
    """The optional unified native library is unavailable."""


class XcvrError(Exception):
    def __init__(self, kind, subject, message):
        self.kind, self.subject, self.message = kind, subject, message
        super().__init__(message)


def _invalid(message):
    return XcvrError("invalid_request", None, message)


class _Options(C.Structure):
    _fields_ = [("size", C.c_size_t), ("assume_nearest_revision", C.c_bool),
                ("acknowledge_startup_interrupt", C.c_bool)]


_Callback = C.CFUNCTYPE(C.c_int32, C.c_void_p, C.c_uint8, C.c_uint8,
                       C.c_uint8, C.c_uint8, C.POINTER(C.c_uint8), C.c_size_t)


class _Transport(C.Structure):
    _fields_ = [("size", C.c_size_t), ("ctx", C.c_void_p),
               ("read", _Callback), ("write", _Callback)]


class _Bytes(C.Structure):
    _fields_ = [("data", C.c_void_p), ("len", C.c_size_t)]


class _PageInput(C.Structure):
    _fields_ = [("label", C.c_char_p), ("bytes", _Bytes)]


_LIBRARIES = {}
_LIBRARY_LOCK = threading.Lock()


def _library_candidates(name):
    yield Path(__file__).resolve().parent / "_native" / name
    if sys.platform == "darwin":
        # Both bare dlopen names and ctypes' dyld_find can search the CWD.
        yield f"@rpath/{name}"
        yield f"/usr/local/lib/{name}"
        yield f"/usr/lib/{name}"
    elif os.name == "nt":
        # ctypes' default DLL search flags omit the CWD. Supplement that
        # search with absolute PATH entries only (unlike find_library).
        yield name
        for directory in os.get_exec_path():
            if os.path.isabs(directory):
                yield Path(directory) / name
    else:
        from ctypes.util import find_library
        found = find_library("openxcvr_unified")
        if found and os.path.isabs(found):
            yield Path(found)
        elif found and found != name and os.path.basename(found) == found:
            yield found
        yield name


def _load():
    override = os.environ.get("OPENXCVR_UNIFIED_LIBRARY")
    key = (override,)
    with _LIBRARY_LOCK:
        if key not in _LIBRARIES:
            # Cache only a successfully loaded and fully bound library.
            _LIBRARIES[key] = _load_library(override)
        return _LIBRARIES[key]


def _load_library(override):
    name = {"darwin": "libopenxcvr_unified.dylib", "win32": "openxcvr_unified.dll"}.get(
        sys.platform, "libopenxcvr_unified.so")
    failures = []
    last_error = None
    candidates = _library_candidates(name) if override is None else (Path(override) if override else "",)
    for path in candidates:
        try:
            if not path:
                raise OSError("expected a path, not an empty value")
            if isinstance(path, Path):
                path = path.absolute()
                if not path.is_file():
                    raise OSError("not a regular library file")
            lib = _bind_library(C.CDLL(path))
            if isinstance(path, Path) and sys.platform == "darwin":
                _check_dyld_file(lib, path)
            return lib
        except (OSError, AttributeError) as error:
            failures.append(f"{str(path)!r}: {error}")
            last_error = error
    source = "discovery" if override is None else f"OPENXCVR_UNIFIED_LIBRARY={override!r}"
    raise LibraryNotFoundError(
        f"Cannot load openxcvr_unified ({source}): {'; '.join(failures)}. Run "
        "cargo build -p openxcvr-unified --release, then point "
        f"OPENXCVR_UNIFIED_LIBRARY at target/release/{name}; "
        "or use the CMake install with -DOPENXCVR_C_UNIFIED=ON "
        "(-DOPENXCVR_C_RICH=ON also installs it on Linux)."
    ) from last_error


def _check_dyld_file(lib, path):
    # DYLD_LIBRARY_PATH can substitute even for an absolute path. Do not
    # accept the substitution for a candidate that names a specific file.
    class DlInfo(C.Structure):
        _fields_ = [("filename", C.c_char_p), ("base", C.c_void_p),
                    ("symbol", C.c_char_p), ("address", C.c_void_p)]

    dladdr = C.CDLL(None).dladdr
    dladdr.argtypes, dladdr.restype = [C.c_void_p, C.POINTER(DlInfo)], C.c_int
    info = DlInfo()
    if not dladdr(C.cast(lib.openxcvr_unified_open_path, C.c_void_p), C.byref(info)) or not info.filename:
        raise OSError("cannot identify the library mapped by dyld")
    actual = os.fsdecode(info.filename)
    if not os.path.samefile(path, actual):
        raise OSError(f"dyld mapped a different library: {actual!r}")


def _bind_library(lib):
    try:
        abi_version = lib.openxcvr_unified_abi_version
    except AttributeError as error:
        raise OSError(
            "missing required symbol openxcvr_unified_abi_version"
        ) from error
    abi_version.argtypes, abi_version.restype = [], C.c_uint32
    actual = abi_version()
    if actual != EXPECTED_ABI_VERSION:
        raise OSError(
            f"ABI version mismatch: expected {EXPECTED_ABI_VERSION}, got {actual}."
        )
    ptr, size, integer = C.c_void_p, C.c_size_t, C.c_int32
    output = [C.POINTER(ptr), C.POINTER(size)]
    opened = [C.POINTER(_Options), C.POINTER(ptr), C.POINTER(ptr)]
    signatures = {
        "open_path": [C.c_char_p, C.POINTER(_Options), C.POINTER(ptr), C.POINTER(ptr)],
        "open_bytes": [ptr, size, C.POINTER(_Options), C.POINTER(ptr), C.POINTER(ptr)],
        "open_transport": [C.POINTER(_Transport), C.POINTER(_Options), C.POINTER(ptr), C.POINTER(ptr)],
        "get_standard_json": [ptr, *output],
        "read_summary_json": [ptr, *output],
        "list_capabilities_json": [ptr, *output],
        "check_support_json": [ptr, integer, *output],
        "get_value_json": [ptr, integer, *output],
        "error_to_json": [ptr, *output],
        "plan_control": [ptr, integer, C.c_uint16, C.c_uint8, C.POINTER(ptr), C.POINTER(ptr)],
        "control_plan_to_json": [ptr, *output],
        "begin_firmware_update": [ptr, ptr, size, C.POINTER(ptr), C.POINTER(ptr)],
        "begin_select_application": [ptr, C.c_uint8, C.POINTER(C.c_uint16), size, C.POINTER(ptr), C.POINTER(ptr)],
        "begin_diagnostics": [ptr, C.POINTER(C.c_uint16), size, C.POINTER(ptr), C.POINTER(ptr)],
        "procedure_next_json": [ptr, *output],
        "procedure_report": [ptr, integer, ptr, size, C.c_uint64, C.POINTER(ptr)],
        "control_plan_check": [ptr, C.POINTER(_Bytes), size, C.POINTER(C.c_bool), C.POINTER(ptr)],
    }
    for name, args in {
        "open_pages": [C.POINTER(_PageInput), size],
        "open_eeprom": [C.c_char_p], "open_i2c": [C.c_uint32],
        "open_i2c_path": [C.c_char_p], "open_kmod": [C.c_uint32],
        "open_eeprom_transport": [C.c_char_p], "open_i2c_transport": [C.c_uint32],
        "open_i2c_path_transport": [C.c_char_p],
    }.items():
        signatures[name] = [*args, *opened]
    for mode in ("", "_clearing"):
        signatures[f"read_field{mode}_json"] = [ptr, C.c_char_p, C.c_uint16, *output]
        signatures[f"read_raw_page{mode}_json"] = [ptr, C.c_uint8, C.c_char_p, *output]
        signatures[f"read_family{mode}_json"] = [ptr, *output]
    for operation in ("read", "write"):
        signatures[f"transport_{operation}"] = [ptr, *([C.c_uint8] * 4), ptr, size, C.POINTER(ptr)]
    # Area functions are vocabulary-driven; empty future areas need no native
    # entry point until their first concept is added to the core.
    for call in AREA_CALLS:
        name = f"read_{call}_json"
        if hasattr(lib, "openxcvr_unified_" + name):
            signatures[name] = [ptr, *output]
    for name, args in signatures.items():
        fn = getattr(lib, "openxcvr_unified_" + name)
        fn.argtypes, fn.restype = args, integer
    for name in ("close", "transport_close", "string_free", "error_free", "control_plan_free", "procedure_free"):
        fn = getattr(lib, "openxcvr_unified_" + name)
        fn.argtypes, fn.restype = [ptr], None
    return lib


def _json_bytes(lib, name, *args):
    out, length = C.c_void_p(), C.c_size_t()
    status = getattr(lib, "openxcvr_unified_" + name)(*args, C.byref(out), C.byref(length))
    try:
        if not out.value:
            raise _invalid("Native call returned no JSON output")
        data = C.string_at(out, length.value).decode("utf-8")
    finally:
        lib.openxcvr_unified_string_free(out)
    return status, data


def _error(obj):
    return XcvrError(obj["kind"], obj.get("subject"), obj["message"])


class _Callbacks:
    def __init__(self, transport):
        self.transport = transport
        self.error = None
        self.context = C.py_object(transport)
        self.read = _Callback(self._read)
        self.write = _Callback(self._write) if callable(getattr(transport, "write", None)) else _Callback()
        self.native = _Transport(C.sizeof(_Transport),
                                 C.cast(C.pointer(self.context), C.c_void_p),
                                 self.read, self.write)

    def _read(self, ctx, addr, page, bank, offset, buf, length):
        try:
            data = self.transport.read(addr, page, bank, offset, length)
            if not isinstance(data, bytes) or len(data) != length:
                raise ValueError(f"Transport read must return exactly {length} bytes")
            C.memmove(buf, data, length)
            return 0
        except BaseException as error:
            self.error = error
            return -1

    def _write(self, ctx, addr, page, bank, offset, buf, length):
        try:
            self.transport.write(addr, page, bank, offset, C.string_at(buf, length))
            return 0
        except BaseException as error:
            self.error = error
            return -1

    def raise_pending(self, native_error=None):
        if self.error is not None:
            error, self.error = self.error, None
            # Interrupts (KeyboardInterrupt, SystemExit) cross the native call
            # as a status like any error, then propagate as themselves: they are
            # never turned into a library error a caller might catch.
            if not isinstance(error, Exception):
                raise error
            raise (native_error or XcvrError("transport", None, str(error))) from error


def _release(lib, handle, callbacks):
    # finalize retains the callbacks/context even if Xcvr is collected first.
    lib.openxcvr_unified_close(handle)


class Procedure:
    """An independent caller-driven stepper. Close it or use a with block.

    Actions are decoded canonical JSON: read, write (hex bytes), wait (inclusive
    nanosecond bounds, max_ns absent when unbounded), finished, or failure.
    Only the caller executes actions, measures elapsed time and decides recovery.
    """

    _WRITTEN, _READ, _WAITED, _FAILED = 1, 2, 3, 4

    def __init__(self, lib, pointer):
        self._lib, self._pointer = lib, pointer
        self._lock = threading.Lock()
        self._finalizer = weakref.finalize(self, lib.openxcvr_unified_procedure_free, pointer)

    def __copy__(self):
        raise TypeError("Procedure owners cannot be copied")

    def __deepcopy__(self, memo):
        raise TypeError("Procedure owners cannot be copied")

    def _require_open(self):
        if not self._finalizer.alive:
            raise _invalid("Procedure is closed")

    def next_action(self) -> dict:
        """Inspect the current action without advancing; terminal actions remain readable."""
        with self._lock:
            self._require_open()
            status, data = _json_bytes(self._lib, "procedure_next_json", self._pointer)
            if status:
                raise _error(json.loads(data))
            return _load_native_json(data)

    def _report(self, kind, data, elapsed_ns):
        elapsed_ns = _unsigned(elapsed_ns, (1 << 64) - 1, "elapsed_ns")
        with self._lock:
            self._require_open()
            err = C.c_void_p()
            status = self._lib.openxcvr_unified_procedure_report(
                self._pointer, kind, data, len(data) if data is not None else 0, elapsed_ns, C.byref(err))
            _check(self._lib, status, err)

    def report_write(self, elapsed_ns: int):
        self._report(self._WRITTEN, None, elapsed_ns)

    def report_read(self, data: bytes, elapsed_ns: int):
        self._report(self._READ, _procedure_bytes(data), elapsed_ns)

    def report_wait(self, elapsed_ns: int):
        self._report(self._WAITED, None, elapsed_ns)

    def report_failure(self, message: str, elapsed_ns: int):
        if not isinstance(message, str):
            raise _invalid("Expected a failure message")
        self._report(self._FAILED, message.encode("utf-8"), elapsed_ns)

    def close(self):
        with self._lock:
            self._finalizer()

    def __enter__(self):
        with self._lock:
            self._require_open()
        return self

    def __exit__(self, *exc):
        self.close()


def _procedure_bytes(data):
    try:
        return memoryview(data).tobytes() if not isinstance(data, bytes) else data
    except TypeError as error:
        raise _invalid("Expected a bytes-like buffer") from error


def _procedure_lanes(lanes):
    values = [_unsigned(lane, 65535, "lane") for lane in lanes]
    return (C.c_uint16 * len(values))(*values)


class Xcvr(ControlMethods):
    def __init__(self, lib, handle, callbacks=None):
        self._lib, self._handle, self._callbacks = lib, handle, callbacks
        self._lock = threading.RLock()
        self._active = 0
        self._finalizer = weakref.finalize(self, _release, lib, handle, callbacks)

    def _raw(self, name, *args):
        with self._lock:
            if not self._finalizer.alive:
                raise _invalid("Module is closed")
            if self._callbacks is not None and self._active == 0:
                self._callbacks.error = None
            self._active += 1
            try:
                status, data = _json_bytes(self._lib, name, self._handle, *args)
                error = _error(json.loads(data)) if status else None
                if self._callbacks is not None:
                    self._callbacks.raise_pending(error)
                if error is not None:
                    raise error
                return data
            finally:
                self._active -= 1

    def _call(self, name, result, *args):
        return result.from_json(_load_native_json(self._raw(name, *args)))

    def _plan_lane(self, concept, lane, on):
        """Select all lanes with None, or one lane with a one-based number."""
        return self._plan_control(concept, 0 if lane is None else _unsigned(lane, 65535, "lane", minimum=1), on)

    def _plan_toggle(self, concept, on):
        return self._plan_control(concept, 0, on)

    def _plan_control(self, concept, lane, on):
        if type(on) is not bool:
            raise _invalid("on must be a boolean")
        with self._lock:
            if not self._finalizer.alive or self._active:
                raise _invalid("Module is closed or busy")
            if self._callbacks is not None:
                self._callbacks.error = None
            self._active += 1
            plan, err = C.c_void_p(), C.c_void_p()
            try:
                status = self._lib.openxcvr_unified_plan_control(
                    self._handle, concept, lane, 1 if on else 0, C.byref(plan), C.byref(err))
                _check(self._lib, status, err, self._callbacks)
                status, data = _json_bytes(self._lib, "control_plan_to_json", plan)
                if status:
                    raise _error(json.loads(data))
                owner = _PlanOwner(self._lib, plan)
                plan = C.c_void_p()
                return ControlPlan(owner, data)
            finally:
                self._lib.openxcvr_unified_control_plan_free(plan)
                self._active -= 1

    def _begin_procedure(self, name, *args) -> Procedure:
        with self._lock:
            if not self._finalizer.alive or self._active:
                raise _invalid("Module is closed or busy")
            fn = getattr(self._lib, "openxcvr_unified_begin_" + name)
            pointer, error = C.c_void_p(), C.c_void_p()
            _check(self._lib, fn(self._handle, *args, C.byref(pointer), C.byref(error)), error)
            try:
                return Procedure(self._lib, pointer)
            except BaseException:
                self._lib.openxcvr_unified_procedure_free(pointer)
                raise

    def plan_firmware_update(self, image: bytes) -> Procedure:
        """Plan an external firmware update; accepting the new firmware before Commit is the caller's responsibility."""
        data = _procedure_bytes(image)
        return self._begin_procedure("firmware_update", data, len(data))

    def plan_select_application(self, application: int, lanes) -> Procedure:
        """Plan a classic AppSel for the supplied contiguous one-based lanes."""
        data = _procedure_lanes(lanes)
        return self._begin_procedure("select_application", _unsigned(application, 255, "application"), data, len(data))

    def plan_diagnostics(self, lanes) -> Procedure:
        """Plan acquisition for distinct one-based lanes; the caller owns the selectors."""
        data = _procedure_lanes(lanes)
        return self._begin_procedure("diagnostics", data, len(data))

    def standard(self):
        return self._call("get_standard_json", Standard)

    def _area_result(self, area):
        call = next(call for call, name in AREA_CALLS.items() if name == area)
        name = f"read_{call}_json"
        if not hasattr(self._lib, "openxcvr_unified_" + name):
            raise XcvrError("unsupported", area, "Area is not implemented by this library")
        return self._call(name, AREA_TYPES[area])

    def summary(self) -> Summary:
        return self._call("read_summary_json", Summary)

    def get(self, concept_name):
        return self._call("get_value_json", Value, _concept_code(concept_name))

    def supports(self, concept_name):
        return self._call("check_support_json", Capabilities,
                          _concept_code(concept_name)).capabilities[0]

    def capabilities(self):
        return self._call("list_capabilities_json", Capabilities)

    def field(self, name, lane=None):
        return self._field("read_field_json", name, lane)

    def field_clearing(self, name, lane=None):
        return self._field("read_field_clearing_json", name, lane)

    def _field(self, call, name, lane):
        return self._call(call, FieldReading, _text_arg(name),
                          0 if lane is None else _unsigned(lane, 65535, "lane", minimum=1))

    def raw_page(self, bank, page):
        return self._call("read_raw_page_json", RawPage, _unsigned(bank, 255, "bank"), _text_arg(page))

    def raw_page_clearing(self, bank, page):
        return self._call("read_raw_page_clearing_json", RawPage, _unsigned(bank, 255, "bank"), _text_arg(page))

    def family(self):
        return self._call("read_family_json", PageSet)

    def family_clearing(self):
        return self._call("read_family_clearing_json", PageSet)

    def close(self):
        with self._lock:
            if self._active:
                raise _invalid("Cannot close a module from its callback")
            self._finalizer()
            self._callbacks = None

    def __enter__(self):
        with self._lock:
            if not self._finalizer.alive:
                raise _invalid("Module is closed")
            return self

    def __exit__(self, *exc):
        self.close()


def _area_method(area):
    def read(self):
        return self._area_result(area)
    return read


for _call_name, _area_name in AREA_CALLS.items():
    setattr(Xcvr, _call_name, _area_method(_area_name))


def _concept_code(name):
    if not isinstance(name, str) or name not in CONCEPT_CODES:
        raise _invalid(f"Unknown concept: {name!r}")
    return CONCEPT_CODES[name]


def _check(lib, status, error, callbacks=None):
    try:
        failure = None
        if status:
            _, data = _json_bytes(lib, "error_to_json", error)
            failure = _error(json.loads(data))
        if callbacks is not None:
            callbacks.raise_pending(failure)
        if failure is not None:
            raise failure
    finally:
        lib.openxcvr_unified_error_free(error)


def _options(assume_nearest_revision, acknowledge_startup_interrupt):
    return _Options(C.sizeof(_Options), assume_nearest_revision, acknowledge_startup_interrupt)


def _open(name, args, assume, acknowledge, callbacks=None, *, transport=False):
    lib = _load()
    opts = _options(assume, acknowledge)
    handle, error = C.c_void_p(), C.c_void_p()
    status = getattr(lib, "openxcvr_unified_open_" + name)(
        *args, C.byref(opts), C.byref(handle), C.byref(error))
    try:
        _check(lib, status, error, callbacks)
        return LiveTransport(lib, handle) if transport else Xcvr(lib, handle, callbacks)
    except BaseException:
        (lib.openxcvr_unified_transport_close if transport else lib.openxcvr_unified_close)(handle)
        raise


def _text_arg(text):
    if not isinstance(text, str) or "\0" in text:
        raise _invalid("Expected text without a NUL byte")
    return text.encode("utf-8")


def _path_arg(path):
    path = os.fsencode(path)
    if b"\0" in path:
        raise _invalid("Path contains a NUL byte")
    return path


def _unsigned(value, maximum, name, *, minimum=0):
    if type(value) is not int or not minimum <= value <= maximum:
        raise _invalid(f"{name} must be an integer in {minimum}..{maximum}")
    return value


def open_path(path, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    return _open("path", (_path_arg(path),), assume_nearest_revision, acknowledge_startup_interrupt)


def open_bytes(data, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    if isinstance(data, Mapping):
        buffers = [(label, bytes(value)) for label, value in data.items()]
        parts = (_PageInput * len(buffers))(*(
            _PageInput(_text_arg(label), _Bytes(C.cast(C.c_char_p(value), C.c_void_p), len(value)))
            for label, value in buffers
        ))
        return _open("pages", (parts, len(parts)), assume_nearest_revision, acknowledge_startup_interrupt)
    data = bytes(data)
    return _open("bytes", (C.c_char_p(data), len(data)), assume_nearest_revision, acknowledge_startup_interrupt)


def open_transport(transport, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    callbacks = _Callbacks(transport)
    return _open("transport", (C.byref(callbacks.native),), assume_nearest_revision,
                 acknowledge_startup_interrupt, callbacks)


def _i2c(bus, assume, acknowledge, transport=False):
    name, arg = ("i2c", _unsigned(bus, 0xffffffff, "bus")) if isinstance(bus, int) else ("i2c_path", _path_arg(bus))
    return _open(name + ("_transport" if transport else ""), (arg,), assume, acknowledge, transport=transport)


def open_i2c(bus, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    return _i2c(bus, assume_nearest_revision, acknowledge_startup_interrupt)


def open_eeprom(path, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    return _open("eeprom", (_path_arg(path),), assume_nearest_revision, acknowledge_startup_interrupt)


def open_kmod(port, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    return _open("kmod", (_unsigned(port, 0xffffffff, "port"),), assume_nearest_revision, acknowledge_startup_interrupt)


def open_i2c_transport(bus, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    return _i2c(bus, assume_nearest_revision, acknowledge_startup_interrupt, transport=True)


def open_eeprom_transport(path, *, assume_nearest_revision=False, acknowledge_startup_interrupt=False):
    return _open("eeprom_transport", (_path_arg(path),), assume_nearest_revision,
                 acknowledge_startup_interrupt, transport=True)


class LiveTransport:
    """Independently owned raw transport; only explicit calls send data writes."""

    def __init__(self, lib, handle):
        self._lib, self._handle = lib, handle
        self._lock = threading.Lock()
        self._close = weakref.finalize(self, lib.openxcvr_unified_transport_close, handle)

    def _io(self, operation, address, page, bank, offset, data, length):
        coords = [_unsigned(v, 255, name) for name, v in
                  zip(("address", "page", "bank", "offset"), (address, page, bank, offset))]
        with self._lock:
            if not self._close.alive:
                raise _invalid("Transport is closed")
            error = C.c_void_p()
            status = getattr(self._lib, "openxcvr_unified_transport_" + operation)(
                self._handle, *coords, data, length, C.byref(error))
            _check(self._lib, status, error)

    def read(self, address, page, bank, offset, length):
        length = _unsigned(length, 256, "length", minimum=1)
        buf = C.create_string_buffer(length)
        self._io("read", address, page, bank, offset, buf, length)
        return buf.raw

    def write(self, address, page, bank, offset, data):
        if not isinstance(data, (bytes, bytearray, memoryview)):
            raise TypeError("LiveTransport.write requires bytes, bytearray or memoryview")
        data = memoryview(data).tobytes()
        self._io("write", address, page, bank, offset, C.c_char_p(data), len(data))

    def close(self):
        with self._lock:
            self._close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


def _number(value):
    if not math.isfinite(value):
        raise ValueError("Non-finite numbers are not canonical JSON")
    if value == 0:
        return "0"
    # CPython's shortest-roundtrip repr uses nearest/ties-even digits. Only
    # notation differs from ECMAScript (fixed in [1e-6, 1e21)).
    negative = "-" if value < 0 else ""
    mantissa, _, exponent = repr(abs(value)).lower().partition("e")
    before, _, after = mantissa.partition(".")
    digits = (before + after).lstrip("0")
    point = len(before) + (int(exponent) if exponent else 0)
    leading = len(before + after) - len(digits)
    point -= leading
    digits = digits.rstrip("0")
    power = point - 1
    if -6 <= power < 21:
        if point <= 0:
            result = "0." + "0" * -point + digits
        elif point >= len(digits):
            result = digits + "0" * (point - len(digits))
        else:
            result = digits[:point] + "." + digits[point:]
    else:
        result = digits[0] + ("." + digits[1:] if len(digits) > 1 else "") + f"e{power:+}"
    return negative + result


def _load_native_json(data):
    # JCS numbers are binary64. A wire integer such as 1152921504606847000
    # denotes 2**60, not the Python integer obtained by parsing its digits.
    def integer(token):
        number = float(token)
        if _number(number) != token:
            raise ValueError("Non-canonical integer in unified JSON")
        return int(number)

    return json.loads(data, parse_int=integer)


def canonical_json(obj) -> str:
    """RFC 8785 encoding. Integers must be exactly representable as binary64."""
    if obj is None:
        return "null"
    if type(obj) is bool:
        return "true" if obj else "false"
    if type(obj) is int:
        try:
            number = float(obj)
        except OverflowError as error:
            raise ValueError("Integer is outside the binary64 range") from error
        if number != obj:
            raise ValueError("Integer is not exactly representable as binary64")
        return _number(number)
    if type(obj) is float:
        return _number(obj)
    if type(obj) is str:
        # ensure_ascii=False preserves Unicode and uses exactly the JCS escapes.
        obj.encode("utf-8")  # reject lone surrogates, rather than emitting invalid UTF-8
        return json.dumps(obj, ensure_ascii=False)
    if type(obj) is list:
        return "[" + ",".join(canonical_json(value) for value in obj) + "]"
    if type(obj) is dict:
        if any(type(key) is not str for key in obj):
            raise ValueError("JSON object keys must be strings")
        keys = sorted(obj, key=lambda key: key.encode("utf-16-be"))
        return "{" + ",".join(canonical_json(key) + ":" + canonical_json(obj[key]) for key in keys) + "}"
    raise ValueError(f"Not a plain JSON value: {type(obj).__name__}")
