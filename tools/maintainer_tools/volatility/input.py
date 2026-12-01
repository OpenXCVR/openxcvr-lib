"""Volatility conformance inputs: vocabulary, schema closure, and standards.

Schema directories, parsed-standard directories, and authority directories are
caller-supplied. This module does not locate the repository from its path.
"""

from __future__ import annotations

import ast
import hashlib
import json
import re
from pathlib import Path
from typing import Any

try:
    import yaml
except ImportError:  # pragma: no cover - _load_yaml then raises; nothing is compared silently
    yaml = None  # type: ignore[assignment]

# ---------------------------------------------------------------------------
# Canonical D1 vocabulary (shared with task 18's validator gate)
# ---------------------------------------------------------------------------

ALLOWED_ACCESS = frozenset({"ro", "rw", "rww", "wo", "wo_sc", "ro_cor", "unknown"})
# Access spellings retired by the D1 migration.
RETIRED_ACCESS_SPELLINGS = frozenset({"cor", "rw_with_state_guard"})
# behavior.latching leaves the vocabulary; its values are retired spellings.
RETIRED_LATCHING_SPELLINGS = frozenset(
    {"clear_on_read", "clear_on_read_when_condition_clears", "implementation_defined"}
)

SUPPORTED_FAMILIES = ("cmis", "sff-8636", "sff-8472")

CMIS_REVISIONS = ("3.0", "4.0", "5.0", "5.1", "5.2", "5.3")
SFF8472_REVISIONS = ("12.5a",)

# The applicable parsed standard file per (family, revision).  This table is
# the applicability map: a receipt may only cite the file of its own revision,
# and a missing applicable file is an error, never a silent skip.
STANDARD_FILENAMES = {
    ("cmis", "3.0"): "cmis__CMIS3p0_Third_Party_Spec.md",
    ("cmis", "4.0"): "cmis__CMIS4p0_Third_Party_Spec.md",
    ("cmis", "5.0"): "cmis__CMIS5p0_Third_Party_Spec.md",
    ("cmis", "5.1"): "cmis__CMIS5p1_Third_Party_Spec.md",
    ("cmis", "5.2"): "cmis__OIF-CMIS-05.2.md",
    ("cmis", "5.3"): "cmis__OIF-CMIS-05.3.md",
    ("sff-8636", "2.11"): "sff-8636__SFF-8636-Rev2.11.md",
    ("sff-8636", "2.12"): "sff-8636__SFF-8636-Rev2.12.md",
    ("sff-8472", "12.5a"): "sff-8472__SFF-8472-Rev12.5a.md",
}
FILE_TO_REVISIONS: dict[str, list[tuple[str, str]]] = {}
for _fam, _rev in STANDARD_FILENAMES:
    FILE_TO_REVISIONS.setdefault(STANDARD_FILENAMES[(_fam, _rev)], []).append((_fam, _rev))

# Completed authority reports whose research this tool reuses (fail closed if
# absent when writing receipts).
AUTHORITY_REPORT_FILES = {
    "cmis": "cmis-byte3-authority.json",
    "sff-8636": "sff8636-byte2-authority.json",
    "sff-8472": "sff8472-byte110-authority.json",
}

# Byte-scoped effects recorded in receipts.
EFFECT_ACK_STARTUP = "acknowledge_startup_interrupt"
EFFECT_CLEAR_ON_READ = "clear_on_read"
EFFECT_ALARM_LATCH = "interrupt_flag_clear_on_read"

# Mismatch kinds (each is an error, never a zero-mismatch pass).
KIND_MISSING_MARKING = "missing_marking"
KIND_UNPARSEABLE_MARKING = "unparseable_marking"
KIND_RETIRED_MARKING = "retired_marking_spelling"
KIND_UNRESOLVED_INPUT = "unresolved_input"
KIND_SKIPPED_FIELD = "skipped_field_or_range"
KIND_EMPTY_COMPARISON = "empty_comparison"
KIND_MISSING_STANDARD = "missing_applicable_standard_comparison"
KIND_NO_STANDARD_AUTHORITY = "no_standard_authority"
KIND_ACCESS_MISMATCH = "access_mismatch"
KIND_MISSING_RESERVED_BIT = "missing_reserved_bit_comparison"
KIND_OMITTED_BYTE_EFFECT = "omitted_byte_scoped_effect"
KIND_BORROWING = "borrowing_another_revision_authority"
KIND_CLAIM_211 = "claiming_211_comparison_from_212_only_input"
KIND_HIDDEN_UNKNOWN = "acknowledging_startup_while_hiding_unknown_constituent"
KIND_MIXED_ACCESS = "mixed_access_not_expanded"
KIND_MISSING_AUTHORITY_REPORT = "missing_authority_report"
KIND_PASSAGE_NOT_FOUND = "authority_passage_not_found_in_standard"
# A row of a parsed standard table that cannot be placed (unparseable span,
# unknown operation spelling, no page context) is recorded, never dropped.
KIND_UNPARSEABLE_ROW = "unparseable_standard_row"
# Equally specific standard rows that disagree about one bit.
KIND_CONFLICTING_ROWS = "conflicting_standard_rows"
# Overlapping schema fields that cover one bit with disagreeing markings.
KIND_OVERLAPPING_FIELDS = "overlapping_fields_disagree"
# Completeness accounting (account_completeness): each is an error that
# blocks a passing receipt.
# A field the schema closure declares that was neither loaded nor reported,
# or a closure file / reference form the loader cannot resolve.
KIND_UNACCOUNTED_INPUT = "unaccounted_schema_input"
# A field applicable at a revision (no since/until excludes it) whose bits
# no typed standard row compared there: unresolved authority, never a pass.
KIND_UNRESOLVED_AT_REVISION = "unresolved_at_applicable_revision"
# A recorded access or read effect with no standard authority behind it.
KIND_UNESTABLISHED_AUTHORITY = "unestablished_authority"
# Conflicting authority sources (writable-block rows, template definitions)
# that would otherwise be resolved by order.
KIND_CONFLICTING_AUTHORITY = "conflicting_authority"
# A whole-byte qualification not backed by eight compared, established,
# conformant constituents.
KIND_UNJUSTIFIED_QUALIFICATION = "unjustified_whole_byte_qualification"


# The only interpretation exceptions for these bytes. A lineage source is
# evidence for the stated inference, not the applicable text of an older rev.
_SFF8636_LINEAGE = ("1.3", "1.4", "1.5", "2.0", "2.5", "2.8")
_STARTUP_READ = "The IntL bit will remain asserted until a read is performed of the Data_Not_Ready bit (Byte 2)."
_SFF8636_STATUS_ROWS = ((0xF0, "Reserved"), (0x08, "Reserved"), (0x04, "Flat_mem"),
                       (0x02, "IntL"), (0x01, "Data_Not_Ready"))
INTERPRETATIONS = {
    "cmis3_management_byte2": {
        "family": "cmis", "applies": ("3.0",), "page": "lower-memory", "offset": 2, "mask": 0xFF,
        "effect": "none", "table": "Table 18- Identifier and Status Summary (Lower Page)",
        "rows": ((0x80, "Flat_mem"), (0x40, "CLEI present"), (0x30, "Reserved"),
                 (0x0C, "TWI Maximum speed"), (0x03, "Reserved")),
        "passages": (
            "This portion of the address space is always directly addressable",
            "The ID and Status fields described in Table 18 provide fundamental memory map characteristics",
        ),
        "inference": "CMIS 3.0 Table 18 assigns no read-triggered function to any constituent of lower byte 2; reading it changes no module state.",
    },
    "sff8636_startup_byte2": {
        "family": "sff-8636", "applies": ("2.11", "2.12"), "page": "lower-memory", "offset": 2, "mask": 0xFF,
        "effect": EFFECT_ACK_STARTUP, "table": "Table 6-3 Status Indicators (Page 00h Bytes 1-2)",
        "rows": _SFF8636_STATUS_ROWS,
        "passages": (_STARTUP_READ,),
        "inference": "SFF-8636 lower byte 2 has no read effect beyond acknowledging startup IntL; reserved bits add no effect and other pending interrupts are not cleared by this acknowledgment.",
    },
    "sff8636_startup_byte2_lineage": {
        "family": "sff-8636", "applies": _SFF8636_LINEAGE, "page": "lower-memory", "offset": 2, "mask": 0xFF,
        "source_revision": "2.12", "effect": EFFECT_ACK_STARTUP,
        "table": "Table 6-3 Status Indicators (Page 00h Bytes 1-2)", "rows": _SFF8636_STATUS_ROWS,
        "passages": (
            _STARTUP_READ,
            "Table 20 Identifier Values and Table 24 Encoding Values modified to point to SFF-8024",
            "Added Revision Compliance Byte. Changed Bytes 1, 131, 138, 146, 164, 188, and 189",
            "Added functionality for QSFP28",
            "Changed the amplitude setting 0 from 200-400 to 100-400mv.",
            "Added text to third sentence of first paragraph to emphasize that both the IntL pin and bit are asserted upon completion of a power up reset.",
            "Byte 2, bits 7-4 now reserved for microQSFP MSA module state field. Improved descriptions for byte 2 bits 1-0.",
            "Improved description of byte 2, bit 2 in Table 6-2.",
        ),
        "inference": "Rev 2.12 change history supports the same single startup acknowledgment on lower byte 2, not historical bit meanings or a direct comparison of the cited older revision.",
    },
}


class InputError(Exception):
    """An input reference failed to resolve (missing file, unparseable YAML)."""


# ---------------------------------------------------------------------------
# Text helpers
# ---------------------------------------------------------------------------

_MD_ESCAPE_RE = re.compile(r"\\([_#*<>|\[\]()`])")
_WS_RE = re.compile(r"\s+")


def norm_text(s: str | None) -> str:
    """Normalize markdown text for comparison (unescape, collapse space)."""
    if not s:
        return ""
    s = _MD_ESCAPE_RE.sub(r"\1", s)
    return _WS_RE.sub(" ", s).strip()


_SPACE_BEFORE_PUNCT_RE = re.compile(r"\s+([,.;:)])")


def passage_norm(s: str | None) -> str:
    """Normalize text for passage search: PDF extraction inserts stray spaces
    before punctuation (e.g. "accessible , albeit"), which must not hide a
    passage that is present."""
    return _SPACE_BEFORE_PUNCT_RE.sub(r"\1", norm_text(s))


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


# ---------------------------------------------------------------------------
# Schema input resolution (fail closed: no silent drops)
# ---------------------------------------------------------------------------


def _load_yaml(path: Path) -> Any:
    if yaml is None:
        raise RuntimeError("PyYAML is required for schema resolution")
    try:
        with open(path, "r", encoding="utf-8") as f:
            return yaml.safe_load(f)
    except Exception as e:  # noqa: BLE001 - reported as unresolved input
        raise InputError(f"Failed to parse YAML file {path}: {e}") from e


def _iter_reference_keys() -> tuple[str, ...]:
    return ("imports", "includes", "field_includes", "cdb_commands", "state_machines", "tom_messages")


# Closure-file kinds that declare no memory-map fields of the family's pages:
# their own payload (enum entries, CDB/TOM message fields, state machines) is
# not a page volatility marking.  Any other file in the closure that declares
# fields must be loaded by load_family_fields or reported.
_NON_MEMORY_MAP_KINDS = frozenset(
    {"enum", "enum_registry", "cdb_command", "state_machine", "tom_message"}
)


def _decl_path(path: Path, schemas_dir: Path) -> str:
    """Stable identity of a schema file for input accounting."""
    try:
        return path.resolve().relative_to(schemas_dir.resolve()).as_posix()
    except ValueError:
        return path.resolve().as_posix()  # outside schemas_dir: still identified


def schema_declarations(family: str, schemas_dir: Path) -> dict[str, Any]:
    """Independent inventory of the memory-map fields the closure declares.

    Walks every file ``compute_schema_closure`` hashes and records each
    field entry it declares as ``file#index`` (or ``file#*`` when the file's
    field payload has a shape no entry can be read from), with the page file
    through which the loader reaches it.  It does not apply the loader's
    rules; ``account_completeness`` requires every declared entry to be
    loaded or reported by an error.  A file that declares fields but is not
    a page included by the family index, nor a ``field_includes`` fragment
    of one (a nested reference, an include of an include), is unsupported:
    it is returned as an error instead of being hashed and never compared.
    """
    schemas_dir = Path(schemas_dir)
    index_path = (schemas_dir / family / "_index.yaml").resolve()
    files = find_schema_closure_files(family, schemas_dir)
    data = {p: _load_yaml(p) for p in files}

    index_data = data.get(index_path)
    index_refs = index_data if isinstance(index_data, dict) else {}
    imported = {(index_path.parent / str(r)).resolve() for r in index_refs.get("imports") or []}
    included = {(index_path.parent / str(r)).resolve() for r in index_refs.get("includes") or []}
    # fragment path -> the page files that reference it
    fragments: dict[Path, list[Path]] = {}
    for p in included:
        d = data.get(p)
        if isinstance(d, dict) and d.get("kind") == "page":
            for r in d.get("field_includes") or []:
                fragments.setdefault((p.parent / str(r)).resolve(), []).append(p)

    declared: dict[str, dict[str, Any]] = {}
    errors: list[dict[str, Any]] = []

    def _declare(path: Path, payload: Any, pages: list[Path]) -> None:
        rel = _decl_path(path, schemas_dir)
        page_rels = [_decl_path(pg, schemas_dir) for pg in pages]
        if isinstance(payload, list):
            for idx, raw in enumerate(payload):
                declared[f"{rel}#{idx}"] = {
                    "file": rel, "pages": page_rels,
                    "name": raw.get("name") if isinstance(raw, dict) else None,
                }
        elif payload:
            declared[f"{rel}#*"] = {"file": rel, "pages": page_rels, "name": None}

    def _carries_fields(d: Any) -> bool:
        # Any memory-map field payload form: a top-level list of entries, a
        # fields list, or field_includes naming more of them.
        return isinstance(d, list) or (
            isinstance(d, dict) and bool(d.get("fields") or d.get("field_includes"))
        )

    # Each closure file lands in exactly one branch below (first match wins,
    # in the order the loader reads them); ``classification`` records it.
    classification: dict[str, str] = {}
    for p in files:
        d = data[p]
        rel = _decl_path(p, schemas_dir)
        kind = d.get("kind") if isinstance(d, dict) else None
        if p in fragments:
            # Before the kind skip: load_family_fields loads a field_includes
            # fragment's fields whatever its kind, so they are declared too.
            classification[rel] = "field_includes_fragment"
            _declare(p, d if isinstance(d, list) else (d.get("fields") if isinstance(d, dict) else d),
                     fragments[p])
        elif isinstance(d, dict) and kind in _NON_MEMORY_MAP_KINDS:
            # Its payload is not a page volatility marking (see
            # _NON_MEMORY_MAP_KINDS); a non-page include still meets the
            # loader's non-page-include check.
            classification[rel] = "non_memory_map"
        elif p in included:
            classification[rel] = "page_include" if (
                isinstance(d, dict) and kind == "page") else "non_page_include"
            if isinstance(d, dict) and kind == "page":
                _declare(p, d.get("fields"), [p])
            else:
                # A non-page include: whatever field payload it carries is
                # declared, so the loader must report it.
                _declare(p, d if isinstance(d, list) else (
                    (d.get("fields") or d.get("field_includes")) if isinstance(d, dict) else None
                ), [p])
        elif p == index_path or p in imported:
            # load_family_fields reads only the index's includes (and
            # load_family_templates only templates from index and imports):
            # any field payload form here is never loaded.
            classification[rel] = "index_or_import"
            if _carries_fields(d):
                errors.append({
                    "kind": KIND_UNACCOUNTED_INPUT, "decl_file": rel,
                    "message": (
                        f"index or imported file {rel!r} declares fields (a top-level list, "
                        "fields or field_includes) outside any page included by the family "
                        "index; load_family_fields never loads them, so they are never compared"
                    ),
                })
        elif _carries_fields(d):
            classification[rel] = "unsupported_nested_reference"
            errors.append({
                "kind": KIND_UNACCOUNTED_INPUT, "decl_file": rel,
                "message": (
                    f"closure file {rel!r} declares fields but is reached only through a "
                    "nested reference (not a page included by the family index nor a "
                    "field_includes fragment of one); this schema form is unsupported and "
                    "its fields would be hashed but never compared"
                ),
            })
        else:
            classification[rel] = "no_field_payload"
    return {"declared": declared, "errors": errors, "classification": classification}


def template_definitions(family: str, schemas_dir: Path) -> dict[str, list[dict[str, Any]]]:
    """Every definition of each template name in the family index and its
    imports, with its source: two differing definitions of one name are an
    order-dependent resolution (account_completeness records it)."""
    index_file = schemas_dir / family / "_index.yaml"
    data = _load_yaml(index_file)
    out: dict[str, list[dict[str, Any]]] = {}
    if not isinstance(data, dict):
        return out  # load_family_templates raises InputError for this index
    sources: list[tuple[Path, Any]] = []
    for imp in data.get("imports") or []:
        imp_path = (index_file.parent / str(imp)).resolve()
        sources.append((imp_path, _load_yaml(imp_path) if imp_path.is_file() else None))
    sources.append((index_file.resolve(), data))
    for path, d in sources:
        for name, body in ((d or {}).get("templates") or {}).items() if isinstance(d, dict) else []:
            out.setdefault(name, []).append({"source": _decl_path(path, schemas_dir), "body": body})
    return out


def find_schema_closure_files(family: str, schemas_dir: Path) -> list[Path]:
    """Find all files in the dependency closure of a schema family.

    Follows _index.yaml imports, includes, field_includes and command/state
    machine references recursively.  Raises InputError on any missing or
    unparseable input: the conformance closure is never silently narrowed.
    """
    family_dir = schemas_dir / family
    index_file = family_dir / "_index.yaml"
    if not index_file.is_file():
        raise InputError(f"Missing _index.yaml for family '{family}' at {index_file}")

    closure: set[Path] = set()
    queue: list[Path] = [index_file.resolve()]

    while queue:
        current = queue.pop(0)
        if current in closure:
            continue  # already hashed once: a duplicate reference adds nothing
        if not current.is_file():
            raise InputError(f"Referenced schema file does not exist: {current}")
        closure.add(current)

        data = _load_yaml(current)
        if not isinstance(data, dict):
            continue  # hashed above; a list/scalar file carries no reference keys to follow

        parent = current.parent
        for key in _iter_reference_keys():
            for ref in data.get(key) or []:
                ref_path = (parent / str(ref)).resolve()
                if ref_path not in closure:
                    queue.append(ref_path)

    return sorted(closure)


def compute_schema_closure(
    family: str, schemas_dir: Path | str, repo_root: Path | str | None = None
) -> tuple[str, list[dict[str, str]]]:
    """Compute the deterministic path-and-content closure hash and file list.

    This is the canonical closure hash implementation; tools/validate-schemas.py
    reuses this exact function so a receipt can only be refreshed together with
    the validator's view of the schemas.
    """
    schemas_path = Path(schemas_dir).resolve()
    root_path = Path(repo_root).resolve() if repo_root else schemas_path.parent

    files = find_schema_closure_files(family, schemas_path)
    file_records: list[dict[str, str]] = []
    hasher = hashlib.sha256()

    for fpath in files:
        try:
            rel_path = fpath.relative_to(root_path).as_posix()
        except ValueError:
            rel_path = fpath.as_posix()  # outside repo_root: still hashed, under its absolute path
        file_records.append({"path": rel_path, "sha256": sha256_file(fpath)})

    file_records.sort(key=lambda x: x["path"])
    for rec in file_records:
        hasher.update(f"{rec['path']}:{rec['sha256']}\n".encode("utf-8"))

    return hasher.hexdigest(), file_records


def load_family_templates(family: str, schemas_dir: Path) -> dict[str, dict[str, Any]]:
    """Load templates from the family index and imported indexes (fail closed)."""
    family_dir = schemas_dir / family
    index_file = family_dir / "_index.yaml"
    if not index_file.is_file():
        raise InputError(f"Missing _index.yaml for family '{family}' at {index_file}")

    data = _load_yaml(index_file)
    if not isinstance(data, dict):
        raise InputError(f"Family index is not a mapping: {index_file}")

    templates: dict[str, dict[str, Any]] = {}
    # Inherited templates first; family templates override.
    for imp in data.get("imports") or []:
        imp_path = (index_file.parent / str(imp)).resolve()
        if not imp_path.is_file():
            raise InputError(f"Imported index does not exist: {imp_path}")
        imp_data = _load_yaml(imp_path)
        if not isinstance(imp_data, dict):
            raise InputError(f"Imported index is not a mapping: {imp_path}")
        templates.update(imp_data.get("templates") or {})
    templates.update(data.get("templates") or {})
    return templates


class SchemaField:
    """A resolved schema field occurrence with its volatility marking."""

    __slots__ = (
        "name", "page_id", "page_address", "page_select", "origin",
        "byte_lo", "byte_hi", "bit_lo", "bit_hi", "access", "is_dynamic",
        "marking_source", "template", "retired", "since", "until", "present_when",
        # decl: the declaring (file#index) entry; uid: this occurrence;
        # overrides: per-revision override keys this tool does not resolve.
        "decl", "uid", "overrides", "changes", "read_effect", "read_effect_scope",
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
        for b in range(self.bit_lo, (self.bit_hi if self.bit_hi is not None else self.bit_lo) + 1):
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
            "is_dynamic": self.is_dynamic,
            "change_source": (
                None if self.is_dynamic is None
                else ("module" if self.is_dynamic else "host_or_neither")
            ),
            "marking_source": self.marking_source,
            "template": self.template,
            "retired_spellings": sorted(self.retired),
            # Revision applicability is a compared marking: recorded (and so
            # hashed) with the field.
            "since": None if self.since is None else str(self.since),
            "until": None if self.until is None else str(self.until),
        }


def _eval_int_expr(expr: str, env: dict[str, int]) -> int:
    """Safely evaluate a simple integer expression over instance indices."""
    try:
        tree = ast.parse(expr.strip(), mode="eval")
    except SyntaxError as e:
        raise InputError(f"Unparseable offset expression {expr!r}: {e}") from e

    def ev(node: ast.AST) -> int:
        if isinstance(node, ast.Expression):
            return ev(node.body)
        if isinstance(node, ast.Constant) and isinstance(node.value, int):
            return node.value
        if isinstance(node, ast.Name):
            if node.id not in env:
                raise InputError(f"Unknown name {node.id!r} in expression {expr!r}")
            return env[node.id]
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.USub, ast.UAdd)):
            val = ev(node.operand)
            return -val if isinstance(node.op, ast.USub) else val
        if isinstance(node, ast.BinOp):
            left, right = ev(node.left), ev(node.right)
            if isinstance(node.op, ast.Add):
                return left + right
            if isinstance(node.op, ast.Sub):
                return left - right
            if isinstance(node.op, ast.Mult):
                return left * right
            if isinstance(node.op, (ast.Div, ast.FloorDiv)):
                if right == 0:
                    raise InputError(f"Division by zero in expression {expr!r}")
                # Schema expressions use '/' with integer semantics.
                return left // right
            if isinstance(node.op, ast.Mod):
                return left % right
        raise InputError(f"Unsupported construct in expression {expr!r}")

    return ev(tree)


def _resolve_field_marking(
    field: dict[str, Any], templates: dict[str, dict[str, Any]], origin: str
) -> tuple[Any, Any, str, str | None, list[str]]:
    """Resolve (access, is_dynamic, marking_source, template, retired) for a field.

    The retired spellings keep their semantic reading so the comparison can
    still report what the marking claims, but every retired spelling is an
    error: the D1 vocabulary has one spelling.
    """
    retired: list[str] = []
    for key in ("flags", "behavior"):
        if field.get(key) is not None and not isinstance(field.get(key), dict):
            # A non-mapping flags/behavior would hide is_dynamic or latching.
            raise InputError(
                f"Field {field.get('name')!r} {key} is not a mapping ({origin}); "
                "its volatility marking cannot be read"
            )
    access = field.get("access")
    is_dynamic = (field.get("flags") or {}).get("is_dynamic")
    marking_source = "field" if access is not None or is_dynamic is not None else "none"
    template_name = field.get("template")

    if template_name is not None:
        if template_name not in templates:
            raise InputError(
                f"Field {field.get('name')!r} references unknown template {template_name!r} ({origin})"
            )
        tmpl = templates[template_name] or {}
        if not isinstance(tmpl, dict) or not isinstance(tmpl.get("behavior") or {}, dict) \
                or not isinstance(tmpl.get("flags") or {}, dict):
            # A non-mapping template (or its flags/behavior) would hide the
            # inherited marking: an unresolved input, never a silent default.
            raise InputError(
                f"Template {template_name!r} (or its flags/behavior) is not a mapping ({origin})"
            )
        if access is None and "access" in tmpl:
            access = tmpl.get("access")
        if is_dynamic is None:
            is_dynamic = (tmpl.get("flags") or {}).get("is_dynamic")
        if marking_source == "none" and (
            "access" in tmpl or (tmpl.get("flags") or {}).get("is_dynamic") is not None
        ):
            marking_source = f"template:{template_name}"

    def _apply_latching(latching: Any, prefix: str) -> None:
        nonlocal access
        if latching is None:
            return  # no behavior.latching key: no retired spelling to record
        retired.append(f"{prefix}={latching}")
        if latching in ("clear_on_read", "clear_on_read_when_condition_clears"):
            if access in (None, "ro"):
                access = "ro_cor"
        elif latching == "implementation_defined":
            if access in (None, "ro"):
                access = "unknown"

    behavior = field.get("behavior")
    if isinstance(behavior, dict):  # non-mapping behavior raised above
        _apply_latching(behavior.get("latching"), "behavior.latching")
    if template_name is not None and template_name in templates:
        tmpl_behavior = (templates[template_name] or {}).get("behavior") or {}
        if isinstance(tmpl_behavior, dict):
            _apply_latching(tmpl_behavior.get("latching"), "template.behavior.latching")

    if isinstance(access, str) and access in RETIRED_ACCESS_SPELLINGS:
        retired.append(f"access={access}")
        if access == "cor":
            access = "ro_cor"
        elif access == "rw_with_state_guard":
            access = "rw"

    return access, is_dynamic, marking_source, template_name, retired


def _field_extent(
    raw: dict[str, Any], off: int, bit_lo_v: Any
) -> tuple[int, int | None, int | None]:
    """(byte_hi, bit_lo, bit_hi) of one field occurrence.

    Raises InputError instead of defaulting: a bit field without bit_width,
    a byte field without a positive size_bytes, or a bit span leaving the
    byte would otherwise be silently narrowed or widened.
    """
    if bit_lo_v is not None:
        if raw.get("bit_width") is None:
            raise InputError("bit field carries no bit_width; its bit span would default to one bit")
        bit_lo = int(bit_lo_v)
        bit_hi = bit_lo + int(raw["bit_width"]) - 1
        if not (0 <= bit_lo <= bit_hi <= 7):
            raise InputError(f"bit span {bit_lo}-{bit_hi} does not fit inside one byte")
        return off, bit_lo, bit_hi
    size = raw.get("size_bytes")
    if size is None or int(size) < 1:
        raise InputError(
            f"byte field carries no positive size_bytes ({size!r}); its extent would default to one byte"
        )
    return off + int(size) - 1, None, None


def load_family_fields(
    family: str, schemas_dir: Path
) -> tuple[list[SchemaField], list[dict[str, Any]]]:
    """Load every page field of a family with resolved volatility markings.

    Raises InputError on unresolved inputs; marking and location problems are
    returned as per-field error dicts so the receipt records them.
    """
    templates = load_family_templates(family, schemas_dir)
    family_dir = schemas_dir / family
    index_data = _load_yaml(family_dir / "_index.yaml")

    fields: list[SchemaField] = []
    errors: list[dict[str, Any]] = []

    includes = list((index_data or {}).get("includes") or [])
    for inc in includes:
        inc_path = (family_dir / str(inc)).resolve()
        if not inc_path.is_file():
            raise InputError(f"Included page file does not exist: {inc_path}")
        inc_decl = _decl_path(inc_path, schemas_dir)
        page_data = _load_yaml(inc_path)
        if not isinstance(page_data, dict) or page_data.get("kind") != "page":
            # A non-page include contributes no memory-map fields when it
            # carries none (e.g. kind: enum registries, which the closure
            # still hashes); an include that DOES carry fields (or
            # field_includes, or is itself a list of field mappings) would
            # silently drop them: an error.
            if isinstance(page_data, list) or (isinstance(page_data, dict) and (
                page_data.get("fields") or page_data.get("field_includes")
            )):
                errors.append({
                    "kind": KIND_SKIPPED_FIELD,
                    "include": str(inc),
                    "decl_file": inc_decl,
                    "page": None,
                    "message": (
                        f"Included file {inc!r} carries fields but is not kind: page "
                        f"(kind: {page_data.get('kind') if isinstance(page_data, dict) else 'list'!r}); "
                        "its fields would be silently dropped"
                    ),
                })
            continue  # no fields declared: account_completeness checks this against the closure
        page_id = page_data.get("id") or inc_path.stem
        if not page_data.get("page_address"):
            # A page without page_address would silently default to lower
            # memory and be compared against the wrong page: an error.
            errors.append({
                "kind": KIND_UNRESOLVED_INPUT,
                "include": str(inc),
                "decl_file": inc_decl,
                "page": page_id,
                "message": f"Page file {inc!r} declares no page_address; its fields cannot be placed",
            })
            continue
        page_address = str(page_data["page_address"])
        page_select = page_data.get("page_select")
        page_select = str(page_select).lower() if page_select is not None else None
        if not isinstance(page_data.get("fields") or [], list):
            errors.append({
                "kind": KIND_SKIPPED_FIELD,
                "include": str(inc),
                "decl_file": inc_decl,
                "page": page_id,
                "message": f"Page file {inc!r} fields is not a list; its fields would be silently dropped",
            })
            continue
        # (raw entry, declaring file, index within that file's fields list)
        page_fields: list[tuple[Any, str, int]] = [
            (raw, inc_decl, i) for i, raw in enumerate(page_data.get("fields") or [])
        ]

        for fi in page_data.get("field_includes") or []:
            fi_path = (inc_path.parent / str(fi)).resolve()
            if not fi_path.is_file():
                raise InputError(f"field_includes file does not exist: {fi_path}")
            fi_decl = _decl_path(fi_path, schemas_dir)
            fi_data = _load_yaml(fi_path)
            if isinstance(fi_data, dict) and isinstance(fi_data.get("fields"), list):
                page_fields.extend((raw, fi_decl, i) for i, raw in enumerate(fi_data["fields"]))
            elif isinstance(fi_data, list):
                page_fields.extend((raw, fi_decl, i) for i, raw in enumerate(fi_data))
            else:
                # A field_includes payload that is neither a mapping with a
                # fields list nor a list contributes nothing and hides its
                # shape: an error.
                errors.append({
                    "kind": KIND_SKIPPED_FIELD,
                    "include": str(fi),
                    "decl_file": fi_decl,
                    "page": page_id,
                    "message": (
                        f"field_includes file {fi!r} is neither a mapping with a fields "
                        "list nor a list; its fields would be silently dropped"
                    ),
                })

        for raw, decl_file, decl_idx in page_fields:
            decl = f"{decl_file}#{decl_idx}"
            # One fragment may be included by several pages: the occurrence
            # id names the page too.
            occ = decl if decl_file == inc_decl else f"{inc_decl}>{decl}"
            if not isinstance(raw, dict):
                # A non-mapping entry in a fields list is dropped silently
                # otherwise: an error, never a skip.
                errors.append({
                    "kind": KIND_SKIPPED_FIELD,
                    "field": "<non-mapping entry>",
                    "decl": decl,
                    "page": page_id,
                    "message": (
                        f"fields list in {decl_file!r} contains a non-mapping entry "
                        f"({raw!r}); it would be silently dropped"
                    ),
                })
                continue
            name = raw.get("name") or "<unnamed>"
            origin = inc_path.name
            try:
                access, is_dynamic, marking_source, template_name, retired = (
                    _resolve_field_marking(raw, templates, origin)
                )
            except InputError as e:
                errors.append({
                    "kind": KIND_UNRESOLVED_INPUT,
                    "field": name, "decl": decl,
                    "page": page_id,
                    "message": str(e),
                })
                continue

            base = {
                "name": name,
                "page_id": page_id,
                "page_address": page_address,
                "page_select": page_select,
                "origin": origin,
                "access": access,
                "is_dynamic": is_dynamic,
                "marking_source": marking_source,
                "template": template_name,
                "retired": retired,
                "since": raw.get("since"),
                "until": raw.get("until"),
                "present_when": raw.get("present_when"),
                "decl": decl,
                # Per-revision marking overrides (codegen resolve_field_for_rev
                # applies changed_in access/flags/behavior): not resolved here,
                # so account_completeness fails them explicitly.
                "overrides": [k for k in ("changed_in",) if raw.get(k)],
                "changes": raw.get("changed_in") or [],
                **{k: raw.get(k, (templates.get(template_name) or {}).get(k))
                   for k in ("read_effect", "read_effect_scope", "read_effect_provenance")},
            }

            offset_expr = raw.get("offset_expr")
            bit_expr = raw.get("bit_offset_expr")
            instances = raw.get("instances")
            if instances is not None and offset_expr is None and bit_expr is None:
                # instances expand offset expressions; with a literal offset
                # the instance range would silently collapse to one
                # occurrence: an error, never a silent narrowing.
                errors.append({
                    "kind": KIND_SKIPPED_FIELD,
                    "field": name, "decl": decl,
                    "page": page_id,
                    "message": (
                        f"Field {name!r} carries instances without offset_expr/"
                        "bit_offset_expr; the instance range would collapse to a "
                        "single occurrence"
                    ),
                })
                continue
            if offset_expr is not None or bit_expr is not None:
                if not isinstance(instances, dict) or "index" not in instances:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": (
                            f"Field {name!r} uses offset expressions without instances; "
                            "cannot be located in the memory map"
                        ),
                    })
                    continue
                idx_name = str(instances["index"])
                # start and the range end (end, or count as end = start +
                # count - 1) must be explicit: a missing key or an empty range
                # silently yields zero or one occurrence.
                if "start" not in instances:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": (
                            f"Field {name!r} instances carry no explicit start; "
                            "the first occurrence would silently default"
                        ),
                    })
                    continue
                if "end" in instances and "count" in instances \
                        and int(instances["end"]) != int(instances["start"]) + int(instances["count"]) - 1:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": (
                            f"Field {name!r} instances carry disagreeing end "
                            f"({instances['end']!r}) and count ({instances['count']!r}); "
                            "the instance range is ambiguous"
                        ),
                    })
                    continue
                if "end" in instances:
                    start = int(instances["start"])
                    end = int(instances["end"])
                elif "count" in instances:
                    start = int(instances["start"])
                    end = start + int(instances["count"]) - 1
                else:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": (
                            f"Field {name!r} instances carry neither end nor count; "
                            "the range would silently default to one occurrence"
                        ),
                    })
                    continue
                if end < start:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": (
                            f"Field {name!r} instances range end {end} < start {start}; "
                            "the field would silently expand to zero occurrences"
                        ),
                    })
                    continue
                for i in range(start, end + 1):
                    env = {idx_name: i}
                    try:
                        if offset_expr is not None:
                            off = _eval_int_expr(str(offset_expr), env)
                        else:
                            off = int(raw["offset"])
                        bit_lo_v = (
                            _eval_int_expr(str(bit_expr), env) if bit_expr is not None
                            else raw.get("bit_offset")
                        )
                        byte_hi, bit_lo, bit_hi = _field_extent(raw, off, bit_lo_v)
                    except (InputError, KeyError, ValueError, TypeError) as e:
                        errors.append({
                            "kind": KIND_SKIPPED_FIELD,
                            "field": name, "decl": decl,
                            "page": page_id,
                            "message": f"Field {name!r} instance {i} could not be located: {e}",
                        })
                        continue
                    fields.append(SchemaField(
                        byte_lo=off, byte_hi=byte_hi, bit_lo=bit_lo, bit_hi=bit_hi,
                        uid=f"{occ}@{i}", **base
                    ))
            else:
                off = raw.get("offset")
                if off is None:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": f"Field {name!r} has no offset; cannot be located",
                    })
                    continue
                try:
                    off = int(off)
                    byte_hi, bit_lo, bit_hi = _field_extent(raw, off, raw.get("bit_offset"))
                except (InputError, ValueError, TypeError) as e:
                    errors.append({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name, "decl": decl,
                        "page": page_id,
                        "message": f"Field {name!r} could not be located: {e}",
                    })
                    continue
                fields.append(SchemaField(
                    byte_lo=off, byte_hi=byte_hi, bit_lo=bit_lo, bit_hi=bit_hi,
                    uid=occ, **base
                ))

    return fields, errors


# ---------------------------------------------------------------------------
# Authority reports (research reuse, fail closed)
# ---------------------------------------------------------------------------


def load_authority_report(authority_dir: Path | None, family: str) -> dict[str, Any]:
    """Load the completed authority report for a family.

    Returns {"path", "sha256", "passages"} where passages are every
    {document, clause_or_table, exact_passage} row found anywhere in the
    report.  Raises InputError when the required report is missing or
    unparseable: the tool never invents the research it reuses.
    """
    filename = AUTHORITY_REPORT_FILES[family]
    if authority_dir is None:
        raise InputError(f"Authority report directory not given; {filename} is required")
    report_path = authority_dir / filename
    if not report_path.is_file():
        raise InputError(f"Required authority report not found: {report_path}")

    try:
        with open(report_path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except Exception as e:  # noqa: BLE001
        raise InputError(f"Authority report {report_path} is not parseable JSON: {e}") from e

    passages: list[dict[str, str]] = []

    def walk(node: Any, doc: str | None = None) -> None:
        if isinstance(node, dict):
            doc = node.get("document") or doc
            if isinstance(node.get("exact_passage"), str):
                passages.append({
                    "document": str(doc or node.get("document") or ""),
                    "clause_or_table": str(node.get("clause_or_table") or ""),
                    "exact_passage": str(node["exact_passage"]),
                })
            for v in node.values():
                walk(v, doc)
        elif isinstance(node, list):
            for v in node:
                walk(v, doc)

    result = data.get("result")
    if isinstance(result, (dict, list)):
        walk(result)
    elif isinstance(result, str):
        # The completed reports embed their evidence as JSON inside the
        # result string, sometimes fenced as ```json blocks, sometimes raw.
        walked = False
        for m in re.finditer(r"```json\s*(\{.*?\})\s*```", result, re.DOTALL):
            try:
                block = json.loads(m.group(1))
            except Exception as e:  # noqa: BLE001 - a lost research block is an error
                raise InputError(
                    f"Authority report {report_path} carries an unparseable JSON evidence "
                    f"block; its research would be silently dropped: {e}"
                ) from e
            walk(block)
            walked = True
        if not walked:
            for candidate in (result.strip(), result[result.find("{"):result.rfind("}") + 1]):
                try:
                    walk(json.loads(candidate))
                    break
                except Exception:  # noqa: BLE001
                    continue  # next candidate; none parsing leaves passages empty -> InputError below
    else:
        walk(data)
    if not passages:
        # A required research input that contributed nothing is an error, not
        # a silent pass: the citations would all fall back while the receipt
        # still names the report.
        raise InputError(
            f"Authority report {report_path} yielded no reusable passages; the "
            "completed research could not be extracted"
        )
    return {
        "path": report_path.name,
        "sha256": sha256_file(report_path),
        "passages": passages,
    }


def find_authority_passage(
    report: dict[str, Any] | None, fragment: str
) -> dict[str, str] | None:
    """Find the report row whose exact_passage contains the fragment."""
    if not report:
        return None  # no report loaded: recorded as missing_authority_report by build_receipt
    frag = passage_norm(fragment)
    for row in report["passages"]:
        if frag and frag in passage_norm(row["exact_passage"]):
            return row
    return None  # caller cites the parsed text and records authority_report_note


# ---------------------------------------------------------------------------
# Parsed standard handling
# ---------------------------------------------------------------------------


class StdRow:
    __slots__ = ("page_ctx", "page_range", "byte_lo", "byte_hi", "bit_lo", "bit_hi",
                 "name", "type_text", "desc", "table_title", "line")

    def __init__(self, **kw: Any) -> None:
        for slot in self.__slots__:
            setattr(self, slot, kw.get(slot))

    @property
    def bit_mask(self) -> int:
        if self.bit_lo is None:
            return 0xFF
        mask = 0
        for b in range(self.bit_lo, (self.bit_hi if self.bit_hi is not None else self.bit_lo) + 1):
            mask |= 1 << b
        return mask

    def is_reserved_name(self) -> bool:
        n = norm_text(self.name).lower()
        d = norm_text(self.desc).lower()
        if n in ("reserved", "-"):
            return True
        if d.startswith("reserved") or "reserved[" in d:
            return True
        # An unnamed row is only reserved when it describes nothing; overview
        # memory-map rows carry their name in the description column.
        if not n and not d:
            return True
        return False

    def is_custom_name(self) -> bool:
        n = norm_text(self.name).lower()
        d = norm_text(self.desc).lower()
        return n == "custom" or d.startswith("custom") or "custom[" in d


class ParsedStandard:
    def __init__(self, filename: str, sha: str, text: str) -> None:
        self.filename = filename
        self.sha256 = sha
        self.text = text
        self.norm_lines = [passage_norm(l) for l in text.splitlines()]
        self.rows: list[StdRow] = []
        # (page_ctx, byte) -> "rw" | "wo"  (SFF-8636 writable memory blocks)
        self.writable_bytes: dict[tuple[str, int], str] = {}
        # (page_ctx, byte) -> line of the writable-block row that placed it.
        self.writable_lines: dict[tuple[str, int], int] = {}
        # Bytes two writable-block rows place with different operations: no
        # authority (never first- or last-row-wins); recorded as an error.
        self.writable_conflicts: set[tuple[str, int]] = set()
        # Rows that could not be ingested (unparseable span, unknown operation
        # spelling, no page context): recorded and surfaced as mismatches, so
        # standard content is never silently dropped.
        self.ingest_errors: list[dict[str, Any]] = []

    def find_passage_line(self, fragment: str) -> int | None:
        frag = passage_norm(fragment)
        if not frag:
            return None  # empty fragment: no passage to locate; caller records not-found
        for idx, line in enumerate(self.norm_lines):
            if frag in line:
                return idx + 1
        return None  # _convention_citation records authority_passage_not_found_in_standard


_TABLE_TITLE_RE = re.compile(r"^Table\s+\S+\s+\S")
_LOWER_CTX_RE = re.compile(r"\bLower\s+(?:Page|Memory)\b", re.I)
_UPPER_PAGE_RE = re.compile(r"Upper Page\s+(?P<page>[0-9A-Fa-f]{2})h", re.I)
_PAGE_PAREN_RE = re.compile(r"\(Page\s+(?P<page>[0-9A-Fa-f]{2})h", re.I)
_PAGE_RANGE_RE = re.compile(
    r"\bPages?\s+(?P<lo>[0-9A-Fa-f]{2})h\s*[-\u2013]\s*(?P<hi>[0-9A-Fa-f]{2})h\b", re.I
)
_PAGE_BARE_RE = re.compile(r"\bPages?\s+(?P<page>[0-9A-Fa-f]{2})h\b", re.I)
_ADDRESS_A_RE = re.compile(r"\[?Address\s+A(?P<page>0|2)h\b", re.I)
# CMIS memory-map field tables live under section 8 (5.x) or 1.7 (3.0/4.0);
# tables elsewhere (state-machine and conformance-rule tables) are not
# field-table Type entries.
_CMIS_MAP_SECTION_RE = re.compile(r"^(8\.|1\.7\b|1\.7\.)")


def _page_context(heading: str) -> str | None:
    h = heading or ""
    if _LOWER_CTX_RE.search(h):
        return "lower"
    m = _UPPER_PAGE_RE.search(h)
    if m:
        return m.group("page").lower() + "h"
    # A page range is checked before a single parenthesized page: a title like
    # "VDM Configuration (Page 20h-23h)" describes the whole range, and the
    # paren pattern would otherwise narrow it to its first page.
    m = _PAGE_RANGE_RE.search(h)
    if m:
        return f"{m.group('lo').lower()}h-{m.group('hi').lower()}h"
    m = _PAGE_PAREN_RE.search(h)
    if m:
        return m.group("page").lower() + "h"
    m = _ADDRESS_A_RE.search(h)
    if m:
        return f"a{m.group('page').lower()}h"
    m = _PAGE_BARE_RE.search(h)
    if m:
        return m.group("page").lower() + "h"
    return None


def _page_value(ctx: str) -> int | None:
    """Numeric page value of a context like 'a1h' or '10h' (None otherwise)."""
    m = re.fullmatch(r"([0-9a-f]{2})h", ctx or "")
    return int(m.group(1), 16) if m else None


def _parse_span(text: str) -> tuple[int, int] | None:
    """Parse '3', '7-4', '129-144' into a sorted (lo, hi); None when unparseable."""
    t = norm_text(text)
    if not t:
        return None
    m = re.fullmatch(r"(\d+)\s*[-\u2013]\s*(\d+)", t)
    if m:
        lo, hi = int(m.group(1)), int(m.group(2))
        return (lo, hi) if lo <= hi else (hi, lo)
    m = re.fullmatch(r"(\d+)", t)
    if m:
        return int(m.group(1)), int(m.group(1))
    return None


def _bits_cell_is_whole_byte(text: str) -> bool:
    t = norm_text(text).lower()
    return not t or t in ("all", "7-0", "0-7")


def _bits_cell_spans_all(text: str, nbytes: int) -> bool:
    """True when a Bits cell covers every bit of an n-byte field: a bit
    count of 8n, a single span of 8n bits ("31-0") or one "7-0" per byte
    ("7-0 7-0")."""
    t = norm_text(text).lower()
    if re.fullmatch(r"\d+", t) and int(t) == 8 * nbytes:
        # A bit COUNT (SFF-8472 "Bits #" = 8/16/32) equal to the field
        # width; never a bit index, since bit indices stop at 7.
        return True
    whole = _parse_span(t)
    if whole is not None and whole == (0, 8 * nbytes - 1):
        return True
    parts = t.split()
    return len(parts) == nbytes and all(_parse_span(x) == (0, 7) for x in parts)


def _parse_bits_cell(text: str) -> tuple[int, int] | None:
    """Parse a Bits cell; None means the whole byte or an unparseable cell
    (callers distinguish them with _bits_cell_is_whole_byte)."""
    t = norm_text(text).lower()
    if not t or t == "all":
        return None  # whole byte
    span = _parse_span(t)
    if span is not None and not (0 <= span[0] <= span[1] <= 7):
        return None  # not a bit span inside one byte: unparseable
    return span


_PAGE_LABEL_RE = re.compile(
    r"^(?:(?:Lower|Upper)\s+)?Pages?\s+(?P<lo>[0-9A-Fa-f]{2})h?"
    r"(?:\s*[-\u2013]\s*(?P<hi>[0-9A-Fa-f]{2})h)?\b",
    re.I,
)


def _page_label_ctx(cell: str) -> str | None:
    """Page context named by a label cell such as 'Page 02h' or 'Page 00-01h'."""
    t = norm_text(cell)
    if re.match(r"^Lower\s+(?:Page|Memory)\b", t, re.I):
        return "lower"
    m = _PAGE_LABEL_RE.match(t)
    if not m:
        return None
    lo = m.group("lo").lower()
    hi = m.group("hi")
    if hi:
        return f"{lo}h-{hi.lower()}h"
    return lo + "h"


_PAGE_FILLER_RE = re.compile(r"^(\d{1,4}|<!--\s*image\s*-->)$")


def _header_names_location(norm_header: list[str]) -> bool:
    """True when a table header carries a column the ingester places rows by."""
    return (
        any(h in ("byte", "byte number", "a2h", "a0h", "address") for h in norm_header)
        or any(h.startswith("byte") for h in norm_header)
        or ("from" in norm_header and "to" in norm_header)
    )


def _header_is_data_row(norm_header: list[str]) -> bool:
    """True when a 'header' line is shaped like a field-table data row: one
    of its first two cells is a byte or bit number (the header was lost at a
    page break)."""
    return any(
        re.fullmatch(r"\d{1,3}(\s*[-\u2013]\s*\d{1,3})?", h or "")
        for h in norm_header[:2]
    )


def _is_page_break_filler(line: str) -> bool:
    """A line a PDF page break leaves between two segments of one table:
    blank, a bare page/line number, an image marker, or a repeated
    un-numbered running heading (e.g. "## OIF-CMIS-05.3")."""
    t = line.strip()
    if not t or _PAGE_FILLER_RE.match(t):
        return True
    if t.startswith("#"):
        heading = t.lstrip("#").strip()
        return not heading[:1].isdigit() and not _TABLE_TITLE_RE.match(heading)
    return False


def parse_standard_file(path: Path, family: str) -> ParsedStandard:
    """Parse a parsed-standard markdown file into rows and byte access maps."""
    raw = path.read_text(encoding="utf-8", errors="replace")
    std = ParsedStandard(path.name, sha256_file(path), raw)
    lines = raw.splitlines()

    page_ctx: str | None = None
    table_title = ""
    in_map_section = family != "cmis"
    # A table split by a PDF page break continues as a new markdown table
    # with the same header, separated only by blank lines; its first rows
    # carry the previous segment's byte (e.g. SFF-8472 Table 9-17 byte 116
    # bits 5-0).  The carry passes only across such a continuation.
    prev_table: dict[str, Any] | None = None
    idx = 0
    while idx < len(lines):
        line = lines[idx]
        stripped = line.strip()
        if line.startswith("#"):
            heading = line.lstrip("#").strip()
            ctx = _page_context(heading)
            if ctx:
                page_ctx = ctx
            if family == "cmis" and heading[:1].isdigit():
                # Only numbered headings open or close the memory-map
                # chapters; mid-document junk headings (e.g. a repeated
                # document title) leave the section state alone.
                in_map_section = bool(_CMIS_MAP_SECTION_RE.match(heading))
            if not _TABLE_TITLE_RE.match(heading):
                table_title = ""
            idx += 1
            continue
        if _TABLE_TITLE_RE.match(stripped):
            # Only a caption followed by its table is a title: a prose
            # sentence that merely starts with "Table N" (e.g. "Table 12-3
            # defines ... address A0h, byte 65") would otherwise refile every
            # later row under the page the sentence mentions.
            nxt = next((l for l in lines[idx + 1:idx + 6] if l.strip()), "")
            if nxt.startswith("|"):
                table_title = stripped
                ctx = _page_context(table_title)
                if ctx:
                    page_ctx = ctx
            idx += 1
            continue
        if line.startswith("|") and idx + 1 < len(lines) and re.match(r"^\|[\s:|-]+\|?\s*$", lines[idx + 1]):
            if not in_map_section:
                # CMIS tables outside the memory-map chapters (8.x / 1.7) are
                # state-machine, timing and conformance tables; measured on
                # the six parsed revisions, none with a Byte/Address column
                # carries an access Type, so no field-table content is lost.
                idx += 1
                # Advance past the table body.
                j = idx + 1
                while j < len(lines) and lines[j].startswith("|"):
                    j += 1
                idx = j
                continue
            header = [c.strip() for c in line.strip().strip("|").split("|")]
            rows: list[tuple[int, list[str]]] = []
            j = idx + 2
            while j < len(lines) and lines[j].startswith("|"):
                rows.append((j + 1, [c.strip() for c in lines[j].strip().strip("|").split("|")]))
                j += 1
            norm_hdr = [norm_text(h).lower() for h in header]
            carry_in: int | None = None
            contiguous = prev_table is not None and all(
                _is_page_break_filler(l) for l in lines[prev_table["end"]:idx]
            )
            if contiguous and prev_table["header"] == norm_hdr:
                carry_in = prev_table["carry_byte"]
                table_title = prev_table["title"]
            elif (
                contiguous
                and prev_table["located"]
                and not _header_names_location(norm_hdr)
                and _header_is_data_row(norm_hdr)
                and len(header) == len(prev_table["raw_header"])
            ):
                # A page break that lost the header: the "header" line is the
                # first data row of the previous table, continued.
                carry_in = prev_table["carry_byte"]
                table_title = prev_table["title"]
                rows = [(idx + 1, header)] + rows
                header = prev_table["raw_header"]
                norm_hdr = prev_table["header"]
            elif in_map_section and not _header_names_location(norm_hdr) \
                    and _header_is_data_row(norm_hdr):
                # A data-shaped header that cannot be joined to a located
                # table: its rows name locations that cannot be placed.
                for ln, cells in [(idx + 1, header)] + rows:
                    std.ingest_errors.append({
                        "kind": KIND_UNPARSEABLE_ROW,
                        "file": std.filename,
                        "table": table_title,
                        "line": ln,
                        "row": " | ".join(norm_text(c) for c in cells),
                        "message": (
                            "table header is a data row (header lost at a page break) "
                            "and no preceding located table continues; its rows cannot "
                            "be placed"
                        ),
                    })
                prev_table = None
                idx = j
                continue
            carry_out = _ingest_table(
                std, family, header, rows, page_ctx, table_title, carry_in
            )
            prev_table = {
                "header": norm_hdr, "raw_header": header, "end": j,
                "carry_byte": carry_out, "title": table_title,
                "located": _header_names_location(norm_hdr),
            }
            idx = j
            continue
        idx += 1
    return std


def _ingest_table(
    std: ParsedStandard,
    family: str,
    header: list[str],
    rows: list[tuple[int, list[str]]],
    page_ctx: str | None,
    table_title: str,
    carry_in: int | None = None,
) -> int | None:
    """Ingest one markdown table; returns the last carried byte (for a
    page-break continuation of the same table)."""
    norm_header = [norm_text(h).lower() for h in header]
    ncols = len(header)

    def col_exact(candidates: tuple[str, ...]) -> int | None:
        for cand in candidates:
            if cand in norm_header:
                return norm_header.index(cand)
        return None

    def col_contains(token: str) -> int | None:
        for k, h in enumerate(norm_header):
            if token in h:
                return k
        return None

    # SFF-8636 writable memory blocks: | Byte | # Bytes | Operation | Description |
    if family == "sff-8636" and "operation" in norm_header and col_exact(("byte",)) is not None:
        op_col = norm_header.index("operation")
        byte_col = norm_header.index("byte")
        count_col = col_exact(("# bytes", "no. of bytes", "number of bytes", "count"))
        page_label: str | None = None

        def _unplaceable(line_no: int, cells: list[str], reason: str) -> None:
            # A row that cannot be placed is recorded, never dropped: the
            # writable-block map is the authority for every writable byte.
            std.ingest_errors.append({
                "kind": KIND_UNPARSEABLE_ROW,
                "file": std.filename,
                "table": table_title,
                "line": line_no,
                "row": " | ".join(norm_text(c) for c in cells),
                "message": reason,
            })

        for line_no, cells in rows:
            if len(cells) <= max(byte_col, op_col):
                _unplaceable(line_no, cells, "writable-block row has no Byte or Operation cell")
                continue
            first = norm_text(cells[byte_col])
            m = re.match(r"Page\s+([0-9A-Fa-f]{2})h", first, re.I)
            if m:
                # "Page 00h" rows in the writable-blocks table are the lower page.
                page_val = m.group(1).lower()
                page_label = "lower" if page_val == "00" else page_val + "h"
                continue  # a page label row: it places later rows, names no block
            op = norm_text(cells[op_col]).lower()
            if "write-only" in op:
                access = "wo"
            elif "read/write" in op or op == "rw":
                access = "rw"
            else:
                _unplaceable(line_no, cells, f"unknown Operation spelling {op!r} in the writable-blocks table")
                continue
            span = _parse_span(first)
            if span is None:
                _unplaceable(line_no, cells, f"unparseable Byte cell {first!r} in the writable-blocks table")
                continue
            # The "# Bytes" column extends a single-byte cell to its block;
            # without it a "start byte + count" row collapses to one byte and
            # the rest of the block silently defaults to read-only.
            count: int | None = None
            if count_col is not None and count_col < len(cells):
                count_text = norm_text(cells[count_col])
                cm = re.fullmatch(r"\d+", count_text)
                count = int(cm.group(0)) if cm else None
                if count is None and count_text and span[0] == span[1]:
                    _unplaceable(line_no, cells, f"unparseable # Bytes cell {count_text!r}: the block span is unknown")
                    continue
            if count is not None:
                if count < 1:
                    _unplaceable(line_no, cells, f"# Bytes count {count} is not a positive span")
                    continue
                count_span = (span[0], span[0] + count - 1)
                if span[1] != span[0] and span != count_span:
                    _unplaceable(
                        line_no, cells,
                        f"Byte cell {first!r} disagrees with # Bytes {count}: "
                        "the block span is ambiguous",
                    )
                    continue
                span = count_span
            if page_label is None:
                _unplaceable(line_no, cells, "writable-block row appears before any Page label; its page is unknown")
                continue
            for b in range(span[0], span[1] + 1):
                key = (page_label, b)
                prior = std.writable_bytes.get(key)
                if prior is not None and prior != access:
                    # Two rows give one byte different operations: the
                    # conflict is an error and the byte keeps no authority.
                    std.writable_conflicts.add(key)
                    std.ingest_errors.append({
                        "kind": KIND_CONFLICTING_ROWS,
                        "file": std.filename,
                        "table": table_title,
                        "page": page_label,
                        "offset": b,
                        "lines": [std.writable_lines.get(key), line_no],
                        "operations": [prior, access],
                        "message": (
                            f"Writable-block rows at lines {std.writable_lines.get(key)} and "
                            f"{line_no} give {page_label} byte {b} different operations "
                            f"({prior} vs {access}); the conflict is never resolved by row order"
                        ),
                    })
                    continue
                std.writable_bytes.setdefault(key, access)
                std.writable_lines.setdefault(key, line_no)
        return None

    # "Address" is the byte column of the memory-map overview tables (CMIS
    # Lower Memory / Page 00h Overview, SFF-8472 Table 12-3): reading it
    # keeps their rows instead of dropping the whole table.
    byte_col = col_exact(("byte", "byte number", "a2h", "a0h", "address"))
    if byte_col is None:
        byte_col = next(
            (k for k, h in enumerate(norm_header) if h.startswith("byte")), None
        )
    # Memory-map overviews with From/To columns (SFF-8636 Table 6-1) give the
    # span as two cells.
    to_col = col_exact(("to",)) if byte_col is None else None
    if byte_col is None and to_col is not None:
        byte_col = col_exact(("from",))
        if byte_col is None:
            to_col = None
    if byte_col is None:
        # A table with no Byte/Address column names no memory-map location
        # (enumeration, timing and compliance-code tables): nothing in it can
        # be placed, so nothing comparison-relevant is lost here.
        return None
    bit_col = col_exact(("bit", "bits", "bit #", "bits #"))
    name_col = (
        col_exact(("name", "field name", "register name", "subject area", "subject"))
        or col_contains("name")
    )
    type_col = col_exact(("type",))
    desc_col = col_contains("description")
    # Some CMIS/SFF-8472 tables carry an explicit "# Bytes" column (e.g.
    # SFF-8472 Tables 4-2/4-3/9-5/9-6); it extends a single-byte cell to its
    # span, so a "start byte + count" row does not collapse to its first byte.
    gen_count_col = col_exact(
        ("# bytes", "no. of bytes", "number of bytes", "size", "size (bytes)")
    )
    # Some CMIS VDM tables carry an explicit Page column (e.g. Table 8-168
    # "VDM Configuration (Page 20h-23h)"); it overrides the title context.
    page_col = col_exact(("page",))

    def _unplaceable_row(line_no: int, cells: list[str], reason: str) -> None:
        # A row that names a location but cannot be placed is recorded,
        # never dropped: it may carry the only authority for that location.
        std.ingest_errors.append({
            "kind": KIND_UNPARSEABLE_ROW,
            "file": std.filename,
            "table": table_title,
            "line": line_no,
            "row": " | ".join(norm_text(c) for c in cells),
            "message": reason,
        })

    carry_byte: int | None = carry_in
    carry_type = ""  # last non-empty Type cell in this table
    # A "Page XXh" label row inside a table (e.g. SFF-8472 Table 4-4) files
    # the rows after it under that page, for the rest of the table.
    label_ctx: str | None = None
    for line_no, cells in rows:
        if len(cells) < 2:
            continue  # a one-cell line carries no Byte and description pair: not a row
        if len(set(cells)) == 1:
            # Repeated divider/label row (the PDF repeats one label across
            # every column); a page label sets the context of later rows.
            lc = _page_context(norm_text(cells[0])) or _page_label_ctx(norm_text(cells[0]))
            if lc:
                label_ctx = lc
                carry_byte = None
            continue
        while len(cells) < ncols:
            cells.append("")
        byte_cell = norm_text(cells[byte_col])
        if to_col is not None and byte_cell:
            to_cell = norm_text(cells[to_col])
            if re.fullmatch(r"\d+", byte_cell) and re.fullmatch(r"\d+", to_cell):
                byte_cell = f"{byte_cell}-{to_cell}"
        span = _parse_span(byte_cell) if byte_cell else None
        if span is None and byte_cell:
            lc = _page_label_ctx(byte_cell)
            if lc:
                label_ctx = lc
                carry_byte = None
                continue
            if re.search(r"\d", byte_cell):
                _unplaceable_row(
                    line_no, cells,
                    f"unparseable Byte cell {byte_cell!r}: the row names a location "
                    "that cannot be placed",
                )
                continue
            continue  # digit-free section label (e.g. "GENERAL USE FIELDS"): names no location
        if span is None:
            span = (carry_byte, carry_byte) if carry_byte is not None else None
        if span is None:
            # A continuation row before any byte: it cannot be placed.
            if any(norm_text(c) for k, c in enumerate(cells) if k != byte_col):
                _unplaceable_row(
                    line_no, cells,
                    "row has no Byte cell and no earlier row to carry one from",
                )
            continue
        # An explicit count column extends a single-byte cell to its span;
        # a range that disagrees with the count is ambiguous and recorded.
        if gen_count_col is not None and gen_count_col < len(cells):
            count_text = norm_text(cells[gen_count_col])
            cm = re.fullmatch(r"\d+", count_text)
            if not cm and count_text and byte_cell and span[1] == span[0]:
                _unplaceable_row(
                    line_no, cells,
                    f"unparseable count cell {count_text!r}: the row's byte span is unknown",
                )
                continue
            if cm:
                gcount = int(cm.group(0))
                gspan = (span[0], span[0] + gcount - 1)
                if span[1] != span[0] and span != gspan:
                    std.ingest_errors.append({
                        "kind": KIND_UNPARSEABLE_ROW,
                        "file": std.filename,
                        "table": table_title,
                        "line": line_no,
                        "row": " | ".join(norm_text(c) for c in cells),
                        "message": (
                            f"Byte cell {byte_cell!r} disagrees with the count column "
                            f"({gcount}): the row span is ambiguous"
                        ),
                    })
                    continue
                if gcount < 1:
                    _unplaceable_row(
                        line_no, cells, f"count column {gcount} is not a positive span"
                    )
                    continue
                span = gspan
        carry_byte = span[1]
        bits = _parse_bits_cell(cells[bit_col]) if bit_col is not None else None
        if bits is None and bit_col is not None and _bits_cell_spans_all(
            cells[bit_col], span[1] - span[0] + 1
        ):
            pass  # "31-0" over a 4-byte field, "7-0 7-0" over two bytes: whole bytes
        elif bits is None and bit_col is not None and not _bits_cell_is_whole_byte(cells[bit_col]):
            # An unparseable Bits cell (e.g. a PDF-merged "7-4 3-0") must
            # not silently widen the row to the whole byte: recorded.
            _unplaceable_row(
                line_no, cells,
                f"unparseable Bits cell {norm_text(cells[bit_col])!r}: the row's bit "
                "span cannot be placed",
            )
            continue
        name = norm_text(cells[name_col]) if name_col is not None and name_col < len(cells) else ""
        type_text = norm_text(cells[type_col]) if type_col is not None and type_col < len(cells) else ""
        desc = norm_text(cells[desc_col]) if desc_col is not None and desc_col < len(cells) else ""
        bits_text = norm_text(cells[bit_col]) if bit_col is not None else ""
        if not byte_cell and not name and not type_text and not bits_text:
            continue  # text-wrap continuation (no byte, bits, name or type): names no location

        # PDF extraction frequently drops the Type cell on rows after the
        # first of a group (e.g. DPDeinitLane7..1 keep only the first "RW").
        # Carry the last non-empty Type within the same table forward for
        # named (non-reserved) rows; reserved rows never inherit, because an
        # empty Type cell is their meaning.
        # Custom rows likewise carry no Type of their own (their access is
        # vendor-defined): inheriting the previous row's Type would invent
        # authority for them.
        reserved_named = (
            name.lower() in ("reserved", "-", "", "custom")
            or desc.lower().startswith(("reserved", "custom"))
            or "reserved[" in desc.lower()
            or "custom[" in desc.lower()
        )
        if type_text:
            carry_type = type_text
        elif not reserved_named and carry_type and type_col is not None:
            type_text = carry_type

        # "(Page 00h ...)" table titles in the SFF-8636 lower-page sections and
        # the CMIS/SFF upper pages share the "00h" context; disambiguate by
        # byte value (lower pages are 0-127, upper pages 128-255).
        ctx = label_ctx or page_ctx
        page_range = None
        range_m = re.fullmatch(r"([0-9a-f]{2})h-([0-9a-f]{2})h", ctx or "")
        if range_m:
            page_range = (int(range_m.group(1), 16), int(range_m.group(2), 16))
            ctx = None
        if ctx == "00h" and span[0] < 128:
            ctx = "lower"
        # An explicit Page column (e.g. 20h/21h/22h/23h in the CMIS VDM
        # configuration table) files the row under its own page.
        if page_col is not None and page_col < len(cells):
            pm = re.fullmatch(r"([0-9A-Fa-f]{2})h", norm_text(cells[page_col]), re.I)
            if pm:
                page_val = pm.group(1).lower()
                ctx = "lower" if page_val == "00" and span[0] < 128 else page_val + "h"
                page_range = None

        if ctx is None and page_range is None:
            # No heading, title, label or Page cell gives this row a page: it
            # could never match a schema field, so it is recorded.
            _unplaceable_row(line_no, cells, "row has no page context; it cannot be placed")
            continue
        std.rows.append(StdRow(
            page_ctx=ctx, page_range=page_range, byte_lo=span[0], byte_hi=span[1],
            bit_lo=bits[0] if bits else None, bit_hi=bits[1] if bits else None,
            name=name, type_text=type_text, desc=desc,
            table_title=table_title, line=line_no,
        ))
    return carry_byte


# --- CMIS type-cell parsing -------------------------------------------------

_CMIS_ACCESS_TOKENS = [
    ("ro/cor", "ro_cor"),
    ("wo/sc", "wo_sc"),
    ("rww", "rww"),
    ("rw", "rw"),
    ("ro", "ro"),
    ("wo", "wo"),
]


def parse_cmis_type(type_text: str, name: str = "", desc: str = "") -> dict[str, Any]:
    """Parse a CMIS Type cell (and row name/description) into a marking."""
    t = norm_text(type_text).lower()
    access = None
    rest = t
    for token, value in _CMIS_ACCESS_TOKENS:
        if re.search(rf"\b{re.escape(token)}\b", t):
            access = value
            rest = re.sub(rf"\b{re.escape(token)}\b", " ", t)
            break
    support = None
    m = re.search(r"\b(rqd\.?|adv\.?|opt\.?)\b", rest)
    if m:
        support = m.group(1)
    latched = bool(re.match(r"^l[-\u2013]", norm_text(name).lower()))
    clear_on_read_desc = "clear on read" in norm_text(desc).lower()
    return {
        "access": access,
        "support": support,
        "latched_name": latched,
        "clear_on_read_desc": clear_on_read_desc,
        "type_text": norm_text(type_text),
    }


# --- Conventions (verified against the parsed text + authority report) -------

# Distinctive fragments of the researched passages this tool relies on.  Each
# fragment must be present in the parsed standard text and is looked up in the
# completed authority report for its citation (reuse, not repetition).
CONVENTION_PASSAGES: dict[tuple[str, str], dict[str, Any]] = {
    ("cmis", "reserved_3.0"): {
        "fragment": "Reserved bytes are for future use and shall not be used and shall be set to 0",
        "applies": ("3.0",),
        "meaning": "byte-scoped reserved statement only; no bit-level read-effect authority",
    },
    ("cmis", "reserved_4.0"): {
        "fragment": "Reserved locations (bytes, fields, or bits) are for future use",
        "applies": ("4.0",),
        "meaning": "reserved locations accessible and zero-initialized with no other module obligations",
    },
    ("cmis", "reserved_5.x"): {
        "fragment": "such locations are accessible, albeit without associated functionality",
        "applies": ("5.0", "5.1", "5.2", "5.3"),
        "meaning": "reserved locations accessible and zero-initialized with no other module obligations",
    },
    ("cmis", "read_side_effect"): {
        "fragment": "Side effects of a READ",
        "applies": ("5.0", "5.1", "5.2", "5.3"),
        "meaning": "read side effects must be specified to exist; COR is byte-scoped",
    },
    ("cmis", "access_types"): {
        "fragment": "A read-only element with clear-on-read (clear-after-read) side effect",
        "applies": ("5.0", "5.1", "5.2", "5.3"),
        "meaning": "RO/COR definition: all bits in a RO/COR byte are cleared after the byte is read",
    },
    ("cmis", "latched_prose"): {
        "fragment": "until cleared by a read operation that includes the affected bit",
        "applies": ("3.0", "4.0"),
        "meaning": "latched flags clear on read (the L- convention and its prose)",
    },
    ("cmis", "flags_12_13_prose"): {
        "fragment": "Byte 12 is reserved for future Module level flags",
        "applies": ("3.0",),
        "meaning": "byte 12 is reserved and byte 13 is provided for Custom Module Level Flags",
    },
    ("sff-8636", "startup_ack"): {
        "fragment": "The IntL bit will remain asserted until a read is performed of the Data_Not_Ready bit",
        "applies": ("2.11", "2.12"),
        "meaning": "reading byte 2 acknowledges the startup interrupt; other pending interrupts are not asserted cleared",
    },
    ("sff-8636", "alarm_latch"): {
        "fragment": "remain set until the fixed-side performs a read operation of the bit",
        "applies": ("2.11", "2.12"),
        "meaning": "bytes 3-21 interrupt flags are latched and cleared by reading the bit",
    },
    ("sff-8636", "reserved_fill"): {
        "fragment": "Reserved memory locations are to be filled with logic zeros",
        "applies": ("2.11", "2.12"),
        "meaning": "write-side fill rule only; no read-effect contract for reserved bits",
    },
    ("sff-8472", "enhanced_options"): {
        "fragment": "remain readable and writable",
        "applies": ("12.5a",),
        "meaning": "byte 110 bits 3 and 6 are host controls (RW); all bits readable",
    },
    ("sff-8472", "latched_flags"): {
        "fragment": "may be latched or nonlatched",
        "applies": ("12.5a",),
        "meaning": "bytes 112-117 flag latching is implementation specific; read effect stays unknown",
    },
}


def _record_passage_error(
    mismatches: list[dict[str, Any]],
    family: str,
    key: str,
    std: ParsedStandard,
    rev: str | None,
    message: str,
) -> None:
    """Record a missing-convention-passage error once per file and key.

    The error reaches the receipt (so --write exits 1): a convention passage
    the comparison relies on must be present in the applicable parsed text.
    """
    for m in mismatches:
        if (
            m.get("kind") == KIND_PASSAGE_NOT_FOUND
            and m.get("convention") == f"{family}/{key}"
            and m.get("source_file") == std.filename
        ):
            return  # already recorded for this file and convention
    mismatches.append({
        "kind": KIND_PASSAGE_NOT_FOUND,
        "convention": f"{family}/{key}",
        "revision": rev,
        "source_file": std.filename,
        "message": message,
    })


def _convention_citation(
    family: str,
    key: str,
    std: ParsedStandard,
    report: dict[str, Any] | None,
    mismatches: list[dict[str, Any]] | None = None,
    rev: str | None = None,
) -> tuple[dict[str, Any] | None, dict[str, Any] | None]:
    """Verify a convention passage in the parsed text; cite where it was read.

    Returns (citation, error).  The citation records the standard file and line
    plus the authority-report row that researched the passage.  An error is
    returned - and recorded into ``mismatches`` (deduplicated per standard
    file and convention key, so it reaches the receipt and ``--write`` exits 1)
    - when the passage is absent from the applicable standard text or the
    convention does not apply to the requested revision: no expectation may
    rest on authority the parsed text does not contain.
    """
    conv = CONVENTION_PASSAGES[(family, key)]
    if rev is not None and rev not in conv["applies"]:
        message = (
            f"Convention passage for {family}/{key} applies only to revisions "
            f"{', '.join(conv['applies'])}, not {rev}; it may not be borrowed "
            f"for {std.filename}"
        )
        if mismatches is not None:
            _record_passage_error(mismatches, family, key, std, rev, message)
        return None, {"kind": KIND_PASSAGE_NOT_FOUND, "message": message}
    line = std.find_passage_line(conv["fragment"])
    report_row = find_authority_passage(report, conv["fragment"])
    if line is None:
        message = (
            f"Convention passage for {family}/{key} not found in parsed standard "
            f"{std.filename}: {conv['fragment']!r}"
        )
        if mismatches is not None:
            _record_passage_error(mismatches, family, key, std, rev, message)
        return None, {"kind": KIND_PASSAGE_NOT_FOUND, "message": message}
    citation = {
        "document": report_row["document"] if report_row else std.filename,
        "clause": report_row["clause_or_table"] if report_row else f"line {line}",
        "passage": conv["fragment"],
        "source_file": std.filename,
        "source_line": line,
        # Only a report row that carries the passage is cited as reused
        # research; otherwise the citation rests on the parsed standard text
        # alone (primary authority, verified above) and says so.
        "authority_report": (report or {}).get("path") if report_row else None,
    }
    if report_row is None:
        citation["authority_report_note"] = (
            "no row of the completed authority report carries this passage; cited "
            "from the parsed standard text"
        )
    return citation, None
