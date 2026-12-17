"""Rust-backed schema IR loader (`openxcvr-codegen dump-ir --format json`).

Eliminates the parallel Python YAML closure walker, template resolver, and AST
integer-expression evaluator. Every schema query consumes the canonical JSON
emitted by `openxcvr-codegen dump-ir --format json` (or a pre-generated
`--ir-json` file).
"""

from __future__ import annotations

from contextlib import contextmanager
import hashlib
import json
import os
import subprocess
from pathlib import Path
from typing import Any, Iterator

from .constants import InputError, sha256_file

_REPO_ROOT = Path(__file__).resolve().parents[2]
_CODEGEN_BIN_CACHE: Path | None = None
_ACTIVE_IR_OVERRIDE: dict[str, Any] | None = None
_SCOPED_FAMILY_CACHE: dict[tuple[str, str], dict[str, Any]] | None = None


class SchemaField:
    """A resolved schema field occurrence with its volatility marking."""

    __slots__ = (
        "name",
        "page_id",
        "page_address",
        "page_select",
        "origin",
        "byte_lo",
        "byte_hi",
        "bit_lo",
        "bit_hi",
        "access",
        "is_dynamic",
        "write_trigger",
        "marking_source",
        "template",
        "retired",
        "since",
        "until",
        "present_when",
        # decl: the declaring (file#index) entry; uid: this occurrence;
        # overrides: per-revision override keys this tool does not resolve.
        "decl",
        "uid",
        "overrides",
        "changes",
        "read_effect",
        "read_effect_scope",
        "read_effect_provenance",
    )

    def __init__(self, **kw: Any) -> None:
        for slot in self.__slots__:
            setattr(self, slot, kw.get(slot))

    @property
    def bit_mask(self) -> int:
        if self.bit_lo is None:
            return 0xFF
        mask = 0
        for b in range(
            self.bit_lo, (self.bit_hi if self.bit_hi is not None else self.bit_lo) + 1
        ):
            mask |= 1 << b
        return mask

    def to_record(self) -> dict[str, Any]:
        return {
            "field_name": self.name,
            "field_id": self.uid,
            "page": self.page_id,
            "page_address": self.page_address,
            "page_select": self.page_select,
            "origin": self.origin,
            "byte_span": [self.byte_lo, self.byte_hi],
            "bits": None if self.bit_lo is None else [self.bit_lo, self.bit_hi],
            "access": self.access,
            "write_trigger": self.write_trigger,
            "is_dynamic": self.is_dynamic,
            "change_source": (
                None
                if self.is_dynamic is None
                else ("module" if self.is_dynamic else "host_or_neither")
            ),
            "marking_source": self.marking_source,
            "template": self.template,
            "retired_spellings": sorted(self.retired or []),
            "since": None if self.since is None else str(self.since),
            "until": None if self.until is None else str(self.until),
        }


def find_codegen_binary(repo_root: Path | None = None) -> Path:
    """Locate (or build once) the `openxcvr-codegen` binary."""
    global _CODEGEN_BIN_CACHE
    env_bin = os.environ.get("OPENXCVR_CODEGEN_BIN")
    if env_bin:
        candidate = Path(env_bin)
        if candidate.is_file():
            return candidate
        raise InputError(f"OPENXCVR_CODEGEN_BIN does not exist: {candidate}")

    if _CODEGEN_BIN_CACHE is not None and _CODEGEN_BIN_CACHE.is_file():
        return _CODEGEN_BIN_CACHE

    root = Path(repo_root).resolve() if repo_root else _REPO_ROOT
    target_dir = (
        Path(os.environ["CARGO_TARGET_DIR"]).resolve()
        if os.environ.get("CARGO_TARGET_DIR")
        else root / "target"
    )
    exe_name = "openxcvr-codegen.exe" if os.name == "nt" else "openxcvr-codegen"
    for profile in ("debug", "release"):
        candidate = target_dir / profile / exe_name
        if candidate.is_file():
            _CODEGEN_BIN_CACHE = candidate
            return candidate

    manifest = root / "Cargo.toml"
    proc = subprocess.run(
        [
            "cargo",
            "build",
            "-q",
            "--manifest-path",
            str(manifest),
            "-p",
            "openxcvr-codegen",
            "--bin",
            "openxcvr-codegen",
        ],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise InputError(
            f"Failed to build openxcvr-codegen binary: {proc.stderr.strip() or proc.stdout.strip()}"
        )
    candidate = target_dir / "debug" / exe_name
    if not candidate.is_file():
        raise InputError(f"Built openxcvr-codegen binary not found at {candidate}")
    _CODEGEN_BIN_CACHE = candidate
    return candidate


@contextmanager
def use_ir_json(ir_json_path: Path | str | None) -> Iterator[None]:
    """Bind a pre-generated `openxcvr-codegen dump-ir --format json` file for this scope."""
    global _ACTIVE_IR_OVERRIDE
    if ir_json_path is None:
        yield
        return
    path = Path(ir_json_path)
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except Exception as e:  # noqa: BLE001
        raise InputError(f"Failed to load --ir-json file {path}: {e}") from e
    if not isinstance(payload, dict) or not isinstance(payload.get("families"), dict):
        raise InputError(f"Invalid dump-ir JSON payload in {path}: missing 'families' object")
    prev = _ACTIVE_IR_OVERRIDE
    _ACTIVE_IR_OVERRIDE = payload
    try:
        yield
    finally:
        _ACTIVE_IR_OVERRIDE = prev


@contextmanager
def scoped_family_ir_cache() -> Iterator[None]:
    """Share a single `dump-ir` call across closure/field/declaration queries within one operation."""
    global _SCOPED_FAMILY_CACHE
    if _SCOPED_FAMILY_CACHE is not None:
        yield
        return
    _SCOPED_FAMILY_CACHE = {}
    try:
        yield
    finally:
        _SCOPED_FAMILY_CACHE = None


def load_family_ir(family: str, schemas_dir: Path | str) -> dict[str, Any]:
    """Load canonical + conformance IR for one family via `openxcvr-codegen dump-ir`."""
    schemas_path = Path(schemas_dir).resolve()
    if _ACTIVE_IR_OVERRIDE is not None:
        families = _ACTIVE_IR_OVERRIDE.get("families") or {}
        if family not in families:
            raise InputError(
                f"Family {family!r} not present in supplied --ir-json "
                f"(available: {sorted(families)})"
            )
        return families[family]

    cache_key = (family, str(schemas_path))
    if _SCOPED_FAMILY_CACHE is not None and cache_key in _SCOPED_FAMILY_CACHE:
        return _SCOPED_FAMILY_CACHE[cache_key]

    codegen_bin = find_codegen_binary()
    proc = subprocess.run(
        [
            str(codegen_bin),
            "dump-ir",
            "--format",
            "json",
            "--schemas",
            str(schemas_path),
            "--family",
            family,
        ],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip() or f"exit status {proc.returncode}"
        raise InputError(detail)

    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError as e:
        raise InputError(f"openxcvr-codegen dump-ir emitted invalid JSON: {e}") from e

    families = payload.get("families") or {}
    if family not in families:
        raise InputError(f"openxcvr-codegen dump-ir omitted family {family!r}")
    result = families[family]
    if _SCOPED_FAMILY_CACHE is not None:
        _SCOPED_FAMILY_CACHE[cache_key] = result
    return result


def find_schema_closure_files(family: str, schemas_dir: Path | str) -> list[Path]:
    """Return every file in the dependency closure of a schema family (via Rust dump-ir)."""
    fam_ir = load_family_ir(family, schemas_dir)
    return sorted(Path(p) for p in fam_ir.get("closure_files") or [])


def compute_schema_closure(
    family: str, schemas_dir: Path | str, repo_root: Path | str | None = None
) -> tuple[str, list[dict[str, str]]]:
    """Compute the deterministic path-and-content closure hash and file list."""
    schemas_path = Path(schemas_dir).resolve()
    root_path = Path(repo_root).resolve() if repo_root else schemas_path.parent

    files = find_schema_closure_files(family, schemas_path)
    file_records: list[dict[str, str]] = []
    hasher = hashlib.sha256()

    for fpath in files:
        try:
            rel_path = fpath.relative_to(root_path).as_posix()
        except ValueError:
            rel_path = fpath.as_posix()
        file_records.append({"path": rel_path, "sha256": sha256_file(fpath)})

    file_records.sort(key=lambda x: x["path"])
    for rec in file_records:
        hasher.update(f"{rec['path']}:{rec['sha256']}\n".encode("utf-8"))

    return hasher.hexdigest(), file_records


def schema_declarations(family: str, schemas_dir: Path | str) -> dict[str, Any]:
    """Independent inventory of memory-map fields declared by the closure (via Rust dump-ir)."""
    fam_ir = load_family_ir(family, schemas_dir)
    return fam_ir["conformance"]["declarations"]


def template_definitions(family: str, schemas_dir: Path | str) -> dict[str, list[dict[str, Any]]]:
    """Every definition of each template name in the family index and its imports."""
    fam_ir = load_family_ir(family, schemas_dir)
    return fam_ir["conformance"]["template_definitions"]


def family_declared_revision(family: str, schemas_dir: Path | str) -> str:
    """Return the family index's `spec.revision` string (empty if omitted)."""
    fam_ir = load_family_ir(family, schemas_dir)
    return str(fam_ir.get("declared_revision") or "").strip()


def load_family_fields(
    family: str, schemas_dir: Path | str
) -> tuple[list[SchemaField], list[dict[str, Any]]]:
    """Load every resolved page field occurrence of a family via Rust dump-ir."""
    fam_ir = load_family_ir(family, schemas_dir)
    conf = fam_ir["conformance"]
    fields_error = conf.get("fields_error")
    if fields_error:
        raise InputError(str(fields_error))
    fields = [SchemaField(**rec) for rec in conf.get("fields") or []]
    errors = list(conf.get("load_errors") or [])
    return fields, errors
