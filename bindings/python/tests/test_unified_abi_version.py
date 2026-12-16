import ctypes
import shutil
import subprocess
import sys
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


@pytest.mark.parametrize("reported", (0, 2))
def test_mismatched_version(library, reported):
    library.openxcvr_unified_abi_version = Mock(return_value=reported)
    with pytest.raises(
        unified.LibraryNotFoundError,
        match=rf"ABI version mismatch.*expected 1.*got {reported}",
    ):
        unified._load()
    assert "openxcvr_unified_open_path" not in vars(library)


def test_library_without_handshake_is_rejected(library):
    assert not hasattr(library, "openxcvr_unified_abi_version")
    with pytest.raises(
        unified.LibraryNotFoundError,
        match=r"missing required symbol openxcvr_unified_abi_version",
    ):
        unified._load()
    assert "openxcvr_unified_open_path" not in vars(library)


@pytest.mark.skipif(
    sys.platform not in ("linux", "darwin") or shutil.which("cc") is None,
    reason="requires Linux/macOS and cc to compile a real shared-library stub",
)
@pytest.mark.parametrize(
    ("source", "pattern"),
    [
        (
            "void openxcvr_unified_open_path(void) {}\n",
            r"missing required symbol openxcvr_unified_abi_version",
        ),
        (
            "#include <stdint.h>\nuint32_t openxcvr_unified_abi_version(void) { return 2u; }\n",
            r"ABI version mismatch: expected 1, got 2\.",
        ),
    ],
    ids=["missing-symbol", "wrong-version"],
)
def test_real_shared_library_handshake_fails_closed(monkeypatch, tmp_path, source, pattern):
    src = tmp_path / "abi_stub.c"
    ext = "dylib" if sys.platform == "darwin" else "so"
    lib_path = tmp_path / f"libopenxcvr_abi_stub.{ext}"
    src.write_text(source, encoding="utf-8")
    flag = "-dynamiclib" if sys.platform == "darwin" else "-shared"
    subprocess.run(
        ["cc", flag, "-fPIC", str(src), "-o", str(lib_path)],
        check=True,
        capture_output=True,
        text=True,
    )
    monkeypatch.setattr(unified, "_LIBRARIES", {})
    monkeypatch.setenv("OPENXCVR_UNIFIED_LIBRARY", str(lib_path))
    with pytest.raises(unified.LibraryNotFoundError, match=pattern):
        unified._load()
