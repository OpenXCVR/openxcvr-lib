import ctypes
from unittest.mock import Mock

import pytest

from openxcvr import unified


class Library:
    def __getattr__(self, name):
        if name == "openxcvr_unified_abi_version":
            raise AttributeError(name)
        function = Mock()
        setattr(self, name, function)
        return function


@pytest.fixture
def library(monkeypatch, tmp_path):
    lib = Library()
    fake_file = tmp_path / "test-unified-library"
    fake_file.write_bytes(b"")
    # _load caches by path; each test needs a fresh load of its own fake.
    monkeypatch.setattr(unified, "_LIBRARIES", {})
    monkeypatch.setenv("OPENXCVR_UNIFIED_LIBRARY", str(fake_file))
    monkeypatch.setattr(ctypes, "CDLL", lambda path: lib)
    return lib


def test_matching_version(library):
    version = library.openxcvr_unified_abi_version = Mock(return_value=1)
    assert unified._load() is library
    version.assert_called_once_with()
    assert version.argtypes == []
    assert version.restype is ctypes.c_uint32


def test_mismatched_version(library):
    library.openxcvr_unified_abi_version = Mock(return_value=2)
    with pytest.raises(unified.LibraryNotFoundError, match=r"ABI version mismatch.*expected 1.*got 2"):
        unified._load()
    assert "openxcvr_unified_open_path" not in vars(library)


def test_library_without_handshake(library):
    assert unified._load() is library
    assert not hasattr(library, "openxcvr_unified_abi_version")
    assert library.openxcvr_unified_open_path.restype is ctypes.c_int32
