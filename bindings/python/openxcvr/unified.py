"""Unified module API. Native code is loaded only by an open operation.

Build with ``cargo build -p openxcvr-unified --release`` or install the rich
CMake binding, then set OPENXCVR_UNIFIED_LIBRARY to the shared library path.
"""
from __future__ import annotations

from dataclasses import dataclass
import ctypes as C
import json
import math
import os
import threading
import weakref

from ._generated.unified_types import (
    AREA_CALLS, AREA_TYPES, CONCEPT_CODES, Capabilities, Health, Identity, Media,
    Readings, Standard, Status, Value, _node, _object,
)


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


class LibraryNotFoundError(OSError):
    """The optional unified native library is unavailable."""


class XcvrError(Exception):
    def __init__(self, kind, subject, message):
        self.kind, self.subject, self.message = kind, subject, message
        super().__init__(message)


def _invalid(message):
    return XcvrError("invalid_request", None, message)


class _Options(C.Structure):
    _fields_ = [("size", C.c_size_t), ("assume_nearest_revision", C.c_bool)]


_Callback = C.CFUNCTYPE(C.c_int32, C.c_void_p, C.c_uint8, C.c_uint8,
                       C.c_uint8, C.c_uint8, C.POINTER(C.c_uint8), C.c_size_t)


class _Transport(C.Structure):
    _fields_ = [("size", C.c_size_t), ("ctx", C.c_void_p),
               ("read", _Callback), ("write", _Callback)]


def _load():
    path = os.environ.get("OPENXCVR_UNIFIED_LIBRARY")
    if path is None:
        from ctypes.util import find_library
        path = find_library("openxcvr_unified")
    try:
        if not path:
            raise OSError("library not found")
        lib = C.CDLL(path)
    except OSError as error:
        raise LibraryNotFoundError(
            f"Cannot load openxcvr_unified ({path!r}). Run "
            "cargo build -p openxcvr-unified --release, then point "
            "OPENXCVR_UNIFIED_LIBRARY at target/release/libopenxcvr_unified.so; "
            "or use the CMake install with -DOPENXCVR_C_RICH=ON."
        ) from error
    ptr, size, integer = C.c_void_p, C.c_size_t, C.c_int32
    output = [C.POINTER(ptr), C.POINTER(size)]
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
    }
    # Area functions are vocabulary-driven; empty future areas need no native
    # entry point until their first concept is added to the core.
    for call in AREA_CALLS:
        name = f"read_{call}_json"
        if hasattr(lib, "openxcvr_unified_" + name):
            signatures[name] = [ptr, *output]
    for name, args in signatures.items():
        fn = getattr(lib, "openxcvr_unified_" + name)
        fn.argtypes, fn.restype = args, integer
    for name in ("close", "string_free", "error_free"):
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

    def raise_pending(self):
        if self.error is not None:
            error, self.error = self.error, None
            # Interrupts (KeyboardInterrupt, SystemExit) cross the native call
            # as a status like any error, then propagate as themselves: they are
            # never turned into a library error a caller might catch.
            if not isinstance(error, Exception):
                raise error
            raise XcvrError("transport", None, str(error)) from error


def _release(lib, handle, callbacks):
    # finalize retains the callbacks/context even if Xcvr is collected first.
    lib.openxcvr_unified_close(handle)


class Xcvr:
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
                if self._callbacks is not None:
                    self._callbacks.raise_pending()
                if status:
                    raise _error(json.loads(data))
                return data
            finally:
                self._active -= 1

    def _call(self, name, result, *args):
        return result.from_json(_load_native_json(self._raw(name, *args)))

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


def _open(name, args, assume, callbacks=None):
    lib = _load()
    opts = _Options(C.sizeof(_Options), assume)
    handle, error = C.c_void_p(), C.c_void_p()
    status = getattr(lib, "openxcvr_unified_open_" + name)(
        *args, C.byref(opts), C.byref(handle), C.byref(error))
    try:
        if callbacks is not None:
            callbacks.raise_pending()
        if status:
            _, data = _json_bytes(lib, "error_to_json", error)
            raise _error(json.loads(data))
        return Xcvr(lib, handle, callbacks)
    except BaseException:
        if handle.value:
            lib.openxcvr_unified_close(handle)
        raise
    finally:
        lib.openxcvr_unified_error_free(error)


def open_path(path, *, assume_nearest_revision=False):
    path = os.fsencode(path)
    if b"\0" in path:
        raise _invalid("Path contains a NUL byte")
    return _open("path", (path,), assume_nearest_revision)


def open_bytes(data, *, assume_nearest_revision=False):
    data = bytes(data)
    buf = C.create_string_buffer(data)
    return _open("bytes", (C.cast(buf, C.c_void_p), len(data)), assume_nearest_revision)


def open_transport(transport, *, assume_nearest_revision=False):
    callbacks = _Callbacks(transport)
    return _open("transport", (C.byref(callbacks.native),), assume_nearest_revision, callbacks)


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
