"""Family comparisons, completeness accounting, and receipt-rule validation.

Paths are arguments. This module does not locate the repository from its path.
"""

from __future__ import annotations

import json
import re
from copy import copy
from pathlib import Path
from typing import Any

from .input import (
    ALLOWED_ACCESS,
    CMIS_REVISIONS,
    CONVENTION_PASSAGES,
    EFFECT_ACK_STARTUP,
    EFFECT_ALARM_LATCH,
    EFFECT_CLEAR_ON_READ,
    FILE_TO_REVISIONS,
    INTERPRETATIONS,
    InputError,
    KIND_ACCESS_MISMATCH,
    KIND_BORROWING,
    KIND_CLAIM_211,
    KIND_CONFLICTING_AUTHORITY,
    KIND_CONFLICTING_ROWS,
    KIND_EMPTY_COMPARISON,
    KIND_HIDDEN_UNKNOWN,
    KIND_MISSING_MARKING,
    KIND_MISSING_RESERVED_BIT,
    KIND_MISSING_STANDARD,
    KIND_MIXED_ACCESS,
    KIND_NO_STANDARD_AUTHORITY,
    KIND_OMITTED_BYTE_EFFECT,
    KIND_OVERLAPPING_FIELDS,
    KIND_PASSAGE_NOT_FOUND,
    KIND_RETIRED_MARKING,
    KIND_SKIPPED_FIELD,
    KIND_UNACCOUNTED_INPUT,
    KIND_UNESTABLISHED_AUTHORITY,
    KIND_UNJUSTIFIED_QUALIFICATION,
    KIND_UNPARSEABLE_MARKING,
    KIND_UNRESOLVED_AT_REVISION,
    SFF8472_REVISIONS,
    STANDARD_FILENAMES,
    StdRow,
    _SFF8636_LINEAGE,
    _convention_citation,
    _load_yaml,
    _page_value,
    load_family_fields,
    norm_text,
    parse_cmis_type,
    parse_standard_file,
    schema_declarations,
    template_definitions,
)

# ---------------------------------------------------------------------------
# Expected-marking derivation and shared comparison helpers
# ---------------------------------------------------------------------------


def _cmis_row_expectation(
    std: ParsedStandard,
    rev: str,
    row: StdRow,
    report: dict[str, Any] | None,
    mismatches: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Derive the expected marking for one CMIS standard row.

    A read effect may rest only on convention authority that is present in the
    parsed text: when the passage is missing, the effect it would establish is
    downgraded to "unknown" and the passage error is recorded into
    ``mismatches`` (never a silent "no read effect" claim).
    """
    parsed = parse_cmis_type(row.type_text, row.name, row.desc)
    access = parsed["access"]
    read_effect: str | None = None
    inference: str | None = None
    byte_effect: dict[str, Any] | None = None
    # True when the row's read effect rests on a convention passage that was
    # verified in the parsed text; the byte builder only derives a byte-scoped
    # effect from established per-bit effects.
    effect_established = False
    authority: dict[str, Any] = {
        "document": std.filename,
        "clause": f"{row.table_title or 'field table'} line {row.line}",
        "source_file": std.filename,
    }

    if access == "ro_cor":
        # The RO/COR spelling is the table's own statement of the access type
        # (the D1 vocabulary maps it to clear-on-read); the byte-scoped
        # semantics ("all bits in the byte are cleared") come from the
        # access-types definition, so the byte effect is only recorded when
        # that passage is present.
        read_effect = EFFECT_CLEAR_ON_READ
        if rev in CONVENTION_PASSAGES[("cmis", "latched_prose")]["applies"]:
            # CMIS 3.0/4.0 type some flags RO/COR ("COR: Clear on read" in
            # the 4.0 acronyms) but carry no access-types definition; their
            # own latched-flag prose establishes the clear, bit-scoped ("a
            # read operation that includes the affected bit").  The 5.x
            # byte-scoped definition is never borrowed.
            conv_key = "latched_prose"
        else:
            conv_key = "access_types"
        cit, err = _convention_citation("cmis", conv_key, std, report, mismatches, rev)
        if err is None and cit is not None and conv_key == "latched_prose":
            authority = cit
            effect_established = True
        elif err is None and cit is not None:
            authority = cit
            byte_effect = {"effect": EFFECT_CLEAR_ON_READ, "scope": "byte"}
            effect_established = True
        else:
            authority = {
                **authority,
                "note": (
                    f"{conv_key} passage not found in the parsed text; "
                    "the scope of the clear-on-read is not established"
                ),
            }
    elif access == "ro" and parsed["latched_name"] and rev in ("3.0", "4.0"):
        cit, err = _convention_citation("cmis", "latched_prose", std, report, mismatches, rev)
        if err is None and cit is not None:
            read_effect = EFFECT_CLEAR_ON_READ
            authority = cit
            effect_established = True
        else:
            # The Type cell says only "RO": without the latched-flag prose the
            # effect is not established - unknown, never a silent "no effect".
            read_effect = "unknown"
    elif access == "ro" and parsed["clear_on_read_desc"] and rev == "4.0":
        cit, err = _convention_citation("cmis", "latched_prose", std, report, mismatches, rev)
        if err is None and cit is not None:
            read_effect = EFFECT_CLEAR_ON_READ
            authority = cit
            effect_established = True
        else:
            read_effect = "unknown"
    elif access is None and row.is_reserved_name():
        # Reserved row: apply only its own revision's reserved-location
        # authority; never borrow 4.0-5.3 authority for 3.0.
        if rev == "3.0":
            access = "unknown"
            read_effect = "unknown"
            cit, err = _convention_citation("cmis", "reserved_3.0", std, report, mismatches, rev)
            if err is None and cit is not None:
                authority = cit
            else:
                authority = {
                    "document": std.filename, "clause": f"line {row.line}",
                    "source_file": std.filename,
                    "note": "reserved-location statement not found in the parsed text",
                }
        else:
            key = "reserved_4.0" if rev == "4.0" else "reserved_5.x"
            cit, err = _convention_citation("cmis", key, std, report, mismatches, rev)
            if err is None and cit is not None:
                authority = cit
                access = "ro"
                read_effect = "none"
                # Established on the cited passage, as an interpretation:
                # readiness then says qualified_with_inference.
                effect_established = True
                inference = (
                    "CMIS reserved-location interpretation: reserved locations are accessible, "
                    "zero-initialized and carry no other module obligations, supporting a "
                    "side-effect-free read (interpretation, not an explicit read-effect sentence)"
                )
            else:
                access = "unknown"
                read_effect = "unknown"
    elif access is None and row.is_custom_name():
        access = "unknown"
        read_effect = "unknown"
    elif access is not None:
        if rev in ("5.0", "5.1", "5.2", "5.3"):
            # The READ side-effect clause is the 5.x authority that side
            # effects must be specified to exist: only with it present is a
            # typed location's "no read effect" established.  Without it the
            # effect stays unknown (never a default "none"); the passage
            # error reaches the receipt.
            cit, err = _convention_citation("cmis", "read_side_effect", std, report, mismatches, rev)
            if err is None and cit is not None:
                authority = cit
                read_effect = "none"
                effect_established = True
            else:
                read_effect = "unknown"
        else:
            # CMIS 3.0/4.0 carry no read-effect passage of their own: the
            # "Side effects of a READ" clause first appears in 5.0 (the parsed
            # 3.0/4.0 texts carry no "side effect" passage at all; 4.0 defines
            # only "RO : Read-Only" and "COR : Clear on read" as acronyms),
            # and the 5.x clause is never borrowed.  A Type cell states the
            # access, not the absence of a read effect, so a typed row with no
            # latched-flag convention (handled above) has an unknown read
            # effect: never a default "none", never qualified.
            read_effect = "unknown"
    else:
        # Untyped and not named reserved/custom: no access authority.
        return {
            "access": None, "read_effect": None, "inference": None,
            "authority": authority, "byte_effect": None,
            "effect_established": False,
            "standard_type": parsed["type_text"] or None,
        }

    return {
        "access": access,
        "read_effect": read_effect,
        "inference": inference,
        "authority": authority,
        "byte_effect": byte_effect,
        "effect_established": effect_established,
        "standard_type": parsed["type_text"] or None,
    }


def _select_bit_row(
    rows: list[StdRow],
    bit: int,
    mismatches: list[dict[str, Any]] | None = None,
    where: dict[str, Any] | None = None,
) -> StdRow | None:
    """The most specific standard row covering a bit.

    Bit-scoped rows from the detailed field tables win over whole-byte rows
    from overview memory maps (which define the byte, not the bit); smaller
    spans win.  Equally specific rows that disagree (different name or Type)
    are a conflict in the standard content: recorded into ``mismatches``,
    never resolved silently by line order.
    """
    candidates = [
        r for r in rows
        if r.bit_lo is None or (r.bit_lo <= bit <= (r.bit_hi if r.bit_hi is not None else r.bit_lo))
    ]
    if not candidates:
        return None  # no row covers the bit: callers record or block qualification
    def rank(r: StdRow) -> tuple[int, int]:
        span = 8 if r.bit_lo is None else (r.bit_hi if r.bit_hi is not None else r.bit_lo) - r.bit_lo + 1
        return (0 if r.bit_lo is not None else 1, span)
    best = min(rank(r) for r in candidates)
    top = sorted((r for r in candidates if rank(r) == best), key=lambda r: -r.line)
    if mismatches is not None and len({(norm_text(r.name), norm_text(r.type_text)) for r in top}) > 1:
        mismatches.append({
            "kind": KIND_CONFLICTING_ROWS,
            **(where or {}),
            "bit": bit,
            "lines": [r.line for r in top],
            "message": (
                f"Equally specific standard rows disagree for bit {bit}: "
                + "; ".join(f"line {r.line} {r.name!r} {r.type_text!r}" for r in top)
            ),
        })
    return top[0]


def _page_ctx_of(field: SchemaField) -> str:
    """Effective standard page context of a field.

    SFF-8472 sub-pages share page_address A2h and are distinguished by
    page_select (e.g. 02h); the parsed standards file them under their own
    page context.
    """
    if field.page_select:
        addr = field.page_select.lower()
    else:
        # load_family_fields refuses a page without page_address, so the
        # fallback is never reached for a loaded field.
        addr = (field.page_address or "lower").lower()
    if addr in ("lower", "lower-memory", "lower_memory"):
        return "lower"
    if addr.endswith("h"):
        return addr[:-1].lower() + "h"
    return addr


def _match_rows(
    std: ParsedStandard, page_ctx: str, byte: int, bit_mask: int | None
) -> list[StdRow]:
    """Standard rows for a byte, optionally overlapping a bit mask."""
    field_page = _page_value(page_ctx)
    out = []
    for row in std.rows:
        # Filters only select the rows for this location; a field no row
        # matches is recorded by every caller (no_standard_authority /
        # missing_applicable_standard_comparison).
        if not (row.byte_lo <= byte <= row.byte_hi):
            continue
        if row.page_ctx == page_ctx:
            pass  # same page: matched
        elif row.page_range and field_page is not None:
            lo, hi = row.page_range
            if not (lo <= field_page <= hi):
                continue
        else:
            continue
        if bit_mask is None or row.bit_mask & bit_mask:
            out.append(row)
    return out


def _dedupe_rows(rows: list[StdRow]) -> list[StdRow]:
    seen: set[tuple[Any, ...]] = set()
    out = []
    for r in rows:
        key = (r.page_ctx, r.byte_lo, r.byte_hi, r.bit_lo, r.bit_hi, r.name, r.type_text, r.line)
        if key not in seen:
            seen.add(key)
            out.append(r)
    return out


def _allowed_schema_access(
    expected_access: str | None, expected_effect: str | None, inference: str | None
) -> list[str]:
    """The schema access spellings that conform at a location.

    - a typed location accepts its own type (plus ro_cor where the standard
      establishes clear-on-read);
    - an honestly Unknown marking conforms wherever the standard leaves the
      read effect undefined or the effect rests on interpretation;
    - a reserved location with only interpretive authority (CMIS 4.0-5.3)
      accepts both the interpretation (ro) and the conservative unknown.
    """
    if expected_access is None:
        return ["unknown"]
    allowed = {expected_access}
    if expected_effect == EFFECT_CLEAR_ON_READ:
        allowed.add("ro_cor")
    if expected_effect == "unknown" or (inference is not None and expected_effect == "none"):
        allowed.add("unknown")
    return sorted(allowed)


def _effect_axis_mismatch(schema_access: str | None, expected: dict[str, Any]) -> str | None:
    """Return a reason when the schema's effect assertion contradicts authority."""
    exp_effect = expected.get("read_effect")
    if schema_access == "ro_cor":
        if exp_effect != EFFECT_CLEAR_ON_READ:
            return "schema asserts clear-on-read; the standard does not establish it for this location"
        return None
    if schema_access in ("ro", "rw", "rww") and exp_effect == EFFECT_CLEAR_ON_READ:
        return "standard establishes clear-on-read; schema marks it without the ro_cor spelling"
    return None


def _rev_key(rev: Any) -> tuple[int, ...] | None:
    """Numeric ordering key of a revision string ('4.0', '5.3'); None when
    it is not a dotted number."""
    m = re.fullmatch(r"\s*(\d+(?:\.\d+)*)\s*", str(rev))
    return tuple(int(x) for x in m.group(1).split(".")) if m else None


def _applies_at(field: SchemaField, rev: str) -> bool:
    """True when the field's revision applicability (since/until) includes
    rev: ``since`` inclusive, ``until`` exclusive, the same rule as the
    codegen's ``applicable_revs`` (crates/openxcvr-codegen/src/ir/version.rs),
    so a marking is compared exactly where generated readers apply it.  An
    unparseable bound is recorded by _record_marking_errors and the field is
    then compared at every revision (never silently dropped)."""
    rk = _rev_key(rev)
    if rk is None:
        return True  # family revision is not dotted-numeric: since/until cannot narrow it
    lo = _rev_key(field.since) if field.since is not None else None
    hi = _rev_key(field.until) if field.until is not None else None
    if lo is not None and rk < lo:
        return False
    # Basis: version.rs documents "`until` (exclusive): field is absent at and
    # after this rev" and filters `*r < u` in applicable_revs.
    if hi is not None and rk >= hi:
        return False
    return True


def _is_lower_byte2(field: SchemaField) -> bool:
    return _page_ctx_of(field) == "lower" and field.byte_lo == field.byte_hi == 2


_BYTE2_CHANGE_KEYS = {
    "rev", "type", "bit_width", "enum_inline", "provenance", "read_effect",
    "read_effect_scope", "read_effect_provenance",
}


def _change_key(change: Any) -> tuple[int, ...] | None:
    return _rev_key(change.get("rev")) if isinstance(change, dict) else None


def _byte2_changes_supported(field: SchemaField) -> bool:
    changes = field.changes
    if not _is_lower_byte2(field) or not isinstance(changes, list):
        return False
    revs = [_change_key(c) for c in changes]
    return (None not in revs and len(set(revs)) == len(revs) and all(
        change.keys() <= _BYTE2_CHANGE_KEYS
        and ("bit_width" not in change or (
            field.bit_lo is not None and type(change["bit_width"]) is int
            and 1 <= change["bit_width"] <= 8 - field.bit_lo
        )) for change in changes
    ))


def _field_at(field: SchemaField, rev: str) -> SchemaField:
    """Resolve effect provenance, and the supported byte-2 width overrides.

    Other changed_in forms retain their existing unaccounted-input gate.
    """
    if not isinstance(field.changes, list) or not field.changes:
        return field
    rk = _rev_key(rev)
    if rk is None:
        return field
    changes = [(key, c) for c in field.changes if (key := _change_key(c)) is not None and key <= rk]
    if not changes:
        return field
    resolved = copy(field)
    for _, change in sorted(changes, key=lambda item: item[0]):
        for key in ("read_effect", "read_effect_scope", "read_effect_provenance"):
            if key in change:
                setattr(resolved, key, change[key])
        if "bit_width" in change and _byte2_changes_supported(field):
            resolved.bit_hi = resolved.bit_lo + change["bit_width"] - 1
    return resolved


def _interpretation_provenance(field: SchemaField) -> dict[str, Any] | None:
    p = field.read_effect_provenance
    return p if isinstance(p, dict) and (
        p.get("kind") == "interpretation" or "interpretation" in p or "applies_to" in p
    ) else None


def _check_interpretation_use(family: str, rev: str, field: SchemaField,
                              mismatches: list[dict[str, Any]]) -> None:
    p = _interpretation_provenance(field)
    if p is None:
        return
    key = p.get("interpretation")
    rule = INTERPRETATIONS.get(key) if isinstance(key, str) else None
    if not (rule and rule["family"] == family and rev in rule["applies"]
            and p.get("kind") == "interpretation" and p.get("applies_to") == list(rule["applies"])
            and _is_lower_byte2(field) and not field.bit_mask & ~rule["mask"]):
        mismatches.append({
            "kind": KIND_BORROWING, "revision": rev, "offset": field.byte_lo, "page": field.page_id,
            "field": field.name,
            "message": f"Interpretation {key!r} does not apply to {family}/{rev} at this field's location and revision scope",
        })


def _covering_fields(
    schema_fields: list[SchemaField], offset: int, bit: int, rev: str
) -> list[SchemaField]:
    """Every schema field applicable at rev that covers one bit (all of
    them, never only the first)."""
    return [
        f for f in schema_fields
        if f.byte_lo <= offset <= f.byte_hi
        and (f.bit_lo is None or (f.bit_lo <= bit <= (f.bit_hi if f.bit_hi is not None else f.bit_lo)))
        and _applies_at(f, rev)
    ]


def _record_marking_errors(field: SchemaField, mismatches: list[dict[str, Any]]) -> bool:
    """Record missing/unparseable/retired marking errors for one field.

    Returns True when the marking is unusable for comparison.
    """
    unusable = False
    where = {"field": field.name, "page": field.page_id, "offset": field.byte_lo}
    if field.access is None:
        mismatches.append({
            **where, "kind": KIND_MISSING_MARKING, "axis": "access",
            "message": f"Field {field.name!r} carries no access marking (field or template)",
        })
        unusable = True
    elif field.access not in ALLOWED_ACCESS:
        mismatches.append({
            **where, "kind": KIND_UNPARSEABLE_MARKING, "axis": "access",
            "value": str(field.access),
            "message": f"Field {field.name!r} access {field.access!r} is not in the D1 vocabulary",
        })
        unusable = True
    if field.is_dynamic is None:
        mismatches.append({
            **where, "kind": KIND_MISSING_MARKING, "axis": "is_dynamic",
            "message": f"Field {field.name!r} carries no flags.is_dynamic marking",
        })
        unusable = True
    for axis in ("since", "until"):
        value = getattr(field, axis)
        if value is not None and _rev_key(value) is None:
            mismatches.append({
                **where, "kind": KIND_UNPARSEABLE_MARKING, "axis": axis,
                "value": str(value),
                "message": (
                    f"Field {field.name!r} {axis} {value!r} is not a revision number; "
                    "its revision applicability cannot be compared"
                ),
            })
            unusable = True
    for spelling in field.retired:
        mismatches.append({
            **where, "kind": KIND_RETIRED_MARKING, "spelling": spelling,
            "message": (
                f"Field {field.name!r} uses retired marking spelling {spelling!r}; "
                "the D1 vocabulary has one spelling"
            ),
        })
    return unusable


def _compare_bits_against_expected(
    schema_access: str | None,
    expected: dict[str, Any],
    where: dict[str, Any],
    mismatches: list[dict[str, Any]],
) -> bool:
    """Compare one marking against one expected location; True on mismatch."""
    if schema_access is None or schema_access not in ALLOWED_ACCESS:
        # The field-level marking error is recorded by _record_marking_errors;
        # this bit cannot conform.
        return True
    allowed = _allowed_schema_access(
        expected.get("access"), expected.get("read_effect"), expected.get("inference")
    )
    if schema_access not in allowed:
        mismatches.append({
            "kind": KIND_ACCESS_MISMATCH,
            "expected": expected.get("access"),
            "allowed": allowed,
            "actual": schema_access,
            "authority": expected.get("authority"),
            **where,
        })
        return True
    reason = _effect_axis_mismatch(schema_access, expected)
    if reason:
        mismatches.append({
            "kind": KIND_ACCESS_MISMATCH,
            "expected": "ro_cor",
            "actual": schema_access,
            "reason": reason,
            "authority": expected.get("authority"),
            **where,
        })
        return True
    return False


def _compare_all_covering(
    covering: list[SchemaField],
    expected: dict[str, Any],
    where: dict[str, Any],
    mismatches: list[dict[str, Any]],
    rev: str | None,
    offset: int,
    bit: int,
) -> str:
    """Compare every overlapping schema field covering one bit.

    Overlapping schema fields covering one bit are all compared; when they
    disagree the overlap itself is an error.  Returns the bit status.
    """
    bit_status = "conformant"
    names = [f.name for f in covering]
    markings = {(f.access, f.is_dynamic) for f in covering}
    if len(markings) > 1:
        mismatches.append({
            "kind": KIND_OVERLAPPING_FIELDS,
            "revision": rev, "offset": offset, "bit": bit,
            "fields": names,
            "markings": [
                f"{f.name}: access={f.access}, is_dynamic={f.is_dynamic}" for f in covering
            ],
            "message": (
                f"Schema fields {names} overlap at byte {offset} bit {bit} with "
                "disagreeing volatility markings; the overlap is an error"
            ),
        })
        bit_status = "mismatch"
    for f in covering:
        if _compare_bits_against_expected(f.access, expected, where, mismatches):
            bit_status = "mismatch"
    return bit_status


def _compare_field_entry(
    field: SchemaField,
    family: str,
    revisions: list[str],
    stds: dict[str, ParsedStandard | None],
    report: dict[str, Any] | None,
    expectation_fn: Any,
    mismatches: list[dict[str, Any]],
    marking_ok: bool,
) -> dict[str, Any]:
    """Compare one schema field against every revision's standard rows."""
    entry = {
        "kind": "field",
        **field.to_record(),
        "expected": {},
        "status": "marking_error" if not marking_ok else "not_compared",
    }
    page_ctx = _page_ctx_of(field)
    any_compared = False
    any_mismatch = not marking_ok
    matched_untyped = False
    source_field = field

    for rev in revisions:
        field = _field_at(source_field, rev)
        std = stds.get(rev)
        if not _applies_at(field, rev):
            # The schema's own revision applicability (since/until) excludes
            # this revision: recorded per revision, compared nowhere else.
            entry["expected"][rev] = {
                "status": "not_applicable_at_revision",
                "since": field.since, "until": field.until,
            }
            continue
        if std is None:
            # The missing standard is recorded by _std_for_revision as
            # missing_applicable_standard_comparison.
            entry["expected"][rev] = {"status": "not_compared"}
            continue
        rows: list[StdRow] = []
        for b in range(field.byte_lo, field.byte_hi + 1):
            mask = field.bit_mask if field.bit_lo is not None else None
            rows.extend(_match_rows(std, page_ctx, b, mask))
        rows = _dedupe_rows(rows)
        if not rows:
            # This revision's tables define no row for the location although
            # the field applies here: unresolved authority, which
            # account_completeness counts as an error (never a pass).
            entry["expected"][rev] = {
                "status": "unresolved",
                "reason": "no standard row for this location at an applicable revision",
            }
            continue

        rev_mismatch = False
        per_rev: dict[str, Any] | None = None
        matched_untyped = False
        compared_rows: list[dict[str, Any]] = []
        typed_mask: dict[int, int] = {}
        for row in rows:
            expected = expectation_fn(std, rev, row, report, mismatches)
            if expected.get("access") is None and expected.get("read_effect") is None:
                # An untyped row carries no access authority; the bytes/bits it
                # alone covers are reported by the partial-coverage check below.
                matched_untyped = True
                continue
            any_compared = True
            for b in range(max(row.byte_lo, field.byte_lo), min(row.byte_hi, field.byte_hi) + 1):
                typed_mask[b] = typed_mask.get(b, 0) | (row.bit_mask & field.bit_mask)
            compared_rows.append({
                "line": row.line,
                "access": expected.get("access"),
                "read_effect": expected.get("read_effect"),
            })
            where = {
                "field": field.name, "page": field.page_id, "revision": rev,
                "offset": field.byte_lo,
                "bits": None if field.bit_lo is None else [field.bit_lo, field.bit_hi],
            }
            if _compare_bits_against_expected(field.access, expected, where, mismatches):
                rev_mismatch = True
                any_mismatch = True
            if per_rev is None:
                per_rev = {
                    "status": "conformant",
                    "access": expected.get("access"),
                    "read_effect": expected.get("read_effect"),
                    "inference": expected.get("inference"),
                    "authority": expected.get("authority"),
                    "standard_type": expected.get("standard_type"),
                    "allowed": _allowed_schema_access(
                        expected.get("access"), expected.get("read_effect"),
                        expected.get("inference"),
                    ),
                }
        if per_rev is None:
            # The revision's tables locate the field but type none of its rows:
            # unresolved authority at an applicable revision, counted by
            # account_completeness.
            entry["expected"][rev] = {
                "status": "unresolved",
                "reason": "only untyped standard rows at an applicable revision",
            }
        else:
            # Every typed row is compared (not only the first, which is the
            # one summarized above); a byte or bit of the field that no typed
            # row covers was compared by nothing: an error, never a partial
            # pass.
            uncovered = {
                b: field.bit_mask & ~typed_mask.get(b, 0)
                for b in range(field.byte_lo, field.byte_hi + 1)
                if field.bit_mask & ~typed_mask.get(b, 0)
            }
            if uncovered:
                rev_mismatch = True
                any_mismatch = True
                mismatches.append({
                    "kind": KIND_NO_STANDARD_AUTHORITY,
                    "field": field.name, "page": field.page_id, "revision": rev,
                    "offset": field.byte_lo,
                    "uncovered": {str(b): m for b, m in sorted(uncovered.items())},
                    "message": (
                        f"Marked field {field.name!r} is only partly covered by {rev} "
                        f"standard rows: bytes {sorted(uncovered)} have bits no typed "
                        "row defines"
                    ),
                })
            per_rev["compared_rows"] = compared_rows
            per_rev["status"] = "mismatch" if rev_mismatch else "conformant"
            entry["expected"][rev] = per_rev

    if not any_compared and not any_mismatch:
        # The marked field was never compared against any revision's applicable
        # content: an error, never a silent skip.
        if matched_untyped:
            detail = (
                "the applicable tables describe this location but carry no access "
                "or read-effect authority for it"
            )
        else:
            detail = "no field-table rows were found for this location"
        mismatches.append({
            "kind": KIND_NO_STANDARD_AUTHORITY,
            "field": field.name,
            "page": field.page_id,
            "offset": field.byte_lo,
            "bits": None if field.bit_lo is None else [field.bit_lo, field.bit_hi],
            "page_address": field.page_address,
            "message": (
                f"Marked field {field.name!r} at {field.page_address} byte(s) "
                f"{field.byte_lo}-{field.byte_hi} has no standard authority: {detail}"
            ),
        })
        entry["status"] = "no_authority"
    elif any_mismatch:
        entry["status"] = "mismatch"
    else:
        entry["status"] = "conformant"
    return entry


def _std_for_revision(
    family: str,
    rev: str,
    standards_dir: Path | None,
    standard_files: list[dict[str, str]],
    mismatches: list[dict[str, Any]],
) -> ParsedStandard | None:
    """Load and parse the applicable standard file for one revision."""
    filename = STANDARD_FILENAMES.get((family, rev))
    if filename is None:
        mismatches.append({
            "kind": KIND_MISSING_STANDARD,
            "revision": rev,
            "message": f"No applicable standard file mapping for {family} revision {rev}",
        })
        return None
    if standards_dir is None:
        mismatches.append({
            "kind": KIND_MISSING_STANDARD,
            "revision": rev,
            "file": filename,
            "message": f"Standards directory not provided; cannot compare {family} revision {rev}",
        })
        return None
    path = standards_dir / filename
    if not path.is_file():
        mismatches.append({
            "kind": KIND_MISSING_STANDARD,
            "revision": rev,
            "file": filename,
            "message": f"Applicable standard file is missing: {path}",
        })
        return None
    std = parse_standard_file(path, family)
    # Rows that could not be ingested are errors that reach the receipt:
    # standard content is never silently dropped.
    mismatches.extend(std.ingest_errors)
    standard_files.append({"revision": rev, "file": filename, "sha256": std.sha256})
    return std


def _interpreted_byte2_entry(
    key: str, std: ParsedStandard, rev: str, schema_fields: list[SchemaField],
    mismatches: list[dict[str, Any]],
) -> dict[str, Any] | None:
    """Compare one lower byte against the interpretation's constituents and passages."""
    rule = INTERPRETATIONS[key]
    family = rule["family"]
    where = {"revision": rev, "offset": 2}
    source_rev = rule.get("source_revision", rev)
    if rev not in rule["applies"] or std.filename != STANDARD_FILENAMES.get((family, source_rev)):
        mismatches.append({"kind": KIND_BORROWING, **where, "source_file": std.filename,
                           "message": f"{key} cannot use this source at revision {rev}"})
        return None
    source = {"source_file": std.filename, "interpretation": key}
    passages = []
    for fragment in rule["passages"]:
        line = std.find_passage_line(fragment)
        if line is None:
            mismatches.append({"kind": KIND_PASSAGE_NOT_FOUND, **where, **source,
                               "message": f"Required interpretation passage not found: {fragment!r}"})
        else:
            passages.append({"source_line": line, "passage": fragment})
    rows = [r for r in _match_rows(std, "lower", 2, None) if r.bit_lo is not None]
    # Match the exact bit slices and names, never a byte-level overview or
    # a different revision's access convention. The SFF-8636 map separately
    # specifies the entire status byte Read-Only, including its reservations.
    table_matches = all(
        r.byte_lo == r.byte_hi == 2 and norm_text(r.table_title) == rule["table"]
        and norm_text(r.type_text) == ("RO RQD" if family == "cmis" and r.name != "Reserved" else "")
        for r in rows
    ) and sorted((r.bit_mask, r.name) for r in rows) == sorted(rule["rows"])
    if family == "sff-8636":
        table_matches = table_matches and any(
            r.bit_lo is None and r.byte_lo <= 2 <= r.byte_hi and r.type_text == "Read-Only"
            for r in _match_rows(std, "lower", 2, None)
        ) and ("lower", 2) not in std.writable_bytes and ("lower", 2) not in std.writable_conflicts
    if not table_matches:
        mismatches.append({"kind": KIND_NO_STANDARD_AUTHORITY, **where, **source,
                           "message": f"{rule['table']} does not establish the expected byte-2 constituents"})
    established = table_matches and len(passages) == len(rule["passages"])
    schema_fields = [_field_at(f, rev) for f in schema_fields if _applies_at(f, rev)]
    bits = []
    unknown_mask = uncovered_mask = 0
    for bit in range(8):
        mask = 1 << bit
        if not rule["mask"] & mask:
            continue
        covering = _covering_fields(schema_fields, 2, bit, rev)
        row = next((r for r in rows if r.bit_mask & mask), None) if table_matches else None
        authority = {**source, "source_line": row.line} if row else None
        effect = rule["effect"] if established else "unknown"
        expected = {"access": "ro" if row else "unknown", "read_effect": effect,
                    "inference": rule["inference"], "authority": authority}
        if not covering:
            uncovered_mask |= mask
            mismatches.append({"kind": KIND_MISSING_RESERVED_BIT, **where, "bit": bit,
                               "message": "Byte-2 constituent is uncovered by the schema"})
            status = "mismatch"
        else:
            status = _compare_all_covering(covering, expected, {**where, "bit": bit}, mismatches, rev, 2, bit)
            for f in covering:
                p = _interpretation_provenance(f) or {}
                scope = f.read_effect_scope or "field"
                expected_scope = "byte" if family == "sff-8636" else "field"
                if f.access == "unknown" or f.read_effect == "unknown":
                    unknown_mask |= mask
                if not ((not f.overrides or _byte2_changes_supported(f))
                        and f.read_effect == rule["effect"] and scope == expected_scope
                        and p.get("kind") == "interpretation" and p.get("interpretation") == key
                        and p.get("applies_to") == list(rule["applies"])
                        and all(isinstance(p.get(k), str) and p[k].strip() for k in ("source", "basis"))):
                    status = "mismatch"
                    mismatches.append({
                        "kind": KIND_HIDDEN_UNKNOWN if family == "sff-8636" else KIND_UNESTABLISHED_AUTHORITY,
                        **where, "bit": bit, "field": f.name,
                        "message": f"Byte-2 constituent does not explicitly record {rule['effect']} with applicable {key} provenance",
                    })
        first = covering[0] if covering else None
        bits.append({
            "bit": bit, "field_name": first.name if first else None,
            "covering_fields": [f.name for f in covering], "covering_field_ids": [f.uid for f in covering],
            "schema_access": first.access if first else "uncovered",
            "schema_change_source": None if not first or first.is_dynamic is None else
                                    ("module" if first.is_dynamic else "host_or_neither"),
            "standard_type": (row.type_text or None) if row and source_rev == rev else None,
            "access_permission": expected["access"], "read_effect": effect, "authority": authority,
            "inference": rule["inference"] if established else None,
            "effect_established": established, "status": status,
        })
    byte_effect = None
    if established:
        byte_effect = {"effect": rule["effect"], "scope": "byte", "authority": {
            **source, "clause": rule["table"], "passages": passages,
        }}
        if family == "sff-8636":
            byte_effect["asserts_other_pending_interrupts_cleared"] = False
    return {
        "kind": "byte", "page": rule["page"], **where,
        "standard_bit_mask": rule["mask"] if table_matches else 0,
        "byte_scoped_effect": byte_effect,
        "unknown_constituents_required": [] if established else [b["bit"] for b in bits],
        "unknown_mask": unknown_mask, "uncovered_mask": uncovered_mask,
        "compared_mask": rule["mask"] if table_matches else 0,
        "whole_byte_qualified": None, "qualification": None, "bits": bits,
    }


# ---------------------------------------------------------------------------
# CMIS comparison
# ---------------------------------------------------------------------------

CMIS_EXPANDED_BYTES = (3, 8, 9, 10, 11, 12, 13)


def _cmis_expanded_byte_entry(
    std: ParsedStandard,
    rev: str,
    report: dict[str, Any] | None,
    offset: int,
    schema_fields: list[SchemaField],
    mismatches: list[dict[str, Any]],
) -> dict[str, Any] | None:
    """Build the per-revision bit-expanded inventory entry for one CMIS byte.

    Byte 3 is the detection/readiness byte; bytes 8-13 are the module-flag
    block (bytes 8-11 RO/COR, byte 12 Reserved, byte 13 Custom), whose
    byte-scoped clear-on-read effect the receipt must record.
    """
    rows = _dedupe_rows(_match_rows(std, "lower", offset, None))
    if not rows and offset in (12, 13) and rev == "3.0":
        # CMIS 3.0 types bytes 12/13 only in the module-flags prose (the
        # table itself carries no rows for them); byte 12 is reserved and
        # byte 13 is Custom, so their read effects stay unknown.  The prose
        # convention applies to 3.0 only: it is never borrowed for 4.0+.
        cit, err = _convention_citation(
            "cmis", "flags_12_13_prose", std, report, mismatches, rev
        )
        if err is None and cit is not None:
            rows = [StdRow(
                page_ctx="lower", byte_lo=offset, byte_hi=offset,
                bit_lo=0, bit_hi=7,
                name="Reserved" if offset == 12 else "Custom",
                type_text="", desc="Reserved" if offset == 12 else "Custom",
                table_title="module-flags prose", line=cit.get("source_line"),
            )]
    if not rows:
        mismatches.append({
            "kind": KIND_MISSING_STANDARD,
            "revision": rev,
            "offset": offset,
            "message": (
                f"CMIS {rev} lower memory byte {offset}: no field-table rows parsed; "
                "the applicable comparison content is missing"
            ),
        })
        return None

    bits: list[dict[str, Any]] = []
    unknown_constituents: list[int] = []
    unknown_mask = 0
    uncovered_mask = 0
    compared_mask = 0
    byte_effect: dict[str, Any] | None = None
    # Every byte-scoped effect a constituent row states; disagreeing
    # candidates are an order-dependent resolution, which
    # account_completeness records (never first-bit-wins).
    byte_effect_candidates: list[dict[str, Any]] = []

    for bit in range(8):
        row = _select_bit_row(
            rows, bit, mismatches, {"revision": rev, "offset": offset}
        )
        if row is None:
            # No standard row (not even a byte-level one) defines this bit.
            # A schema marking there would be compared by nothing: an error.
            covering = _covering_fields(schema_fields, offset, bit, rev)
            if covering:
                mismatches.append({
                    "kind": KIND_NO_STANDARD_AUTHORITY,
                    "revision": rev,
                    "offset": offset,
                    "bit": bit,
                    "fields": [f.name for f in covering],
                    "message": (
                        f"Schema marks CMIS {rev} lower byte {offset} bit {bit} but the "
                        "standard's tables define no row for it; the marking has no "
                        "standard authority"
                    ),
                })
            continue  # not appended: an uncompared bit blocks qualification
        # A bit is only "defined at bit level" when a bit-scoped row covers
        # it; whole-byte overview rows define the byte, not each bit, so an
        # uncovered bit under byte-level coverage is a byte gap (no schema
        # marking exists there to compare), not a missing-bit comparison
        # error - but it still blocks whole-byte qualification.
        bit_defined = any(
            r.bit_lo is not None
            and r.bit_lo <= bit <= (r.bit_hi if r.bit_hi is not None else r.bit_lo)
            for r in rows
        )
        expected = _cmis_row_expectation(std, rev, row, report, mismatches)
        covering = _covering_fields(schema_fields, offset, bit, rev)
        # covering[0] only labels the record: every covering field is
        # compared below and a disagreeing overlap is its own error.
        schema_access = covering[0].access if covering else "uncovered"
        schema_dyn = covering[0].is_dynamic if covering else None

        if expected.get("byte_effect"):
            byte_effect_candidates.append({
                **expected["byte_effect"], "bit": bit, "authority": expected.get("authority"),
            })
        if expected.get("read_effect") == "unknown":
            unknown_constituents.append(bit)

        bit_status = "conformant"
        if not covering and not bit_defined:
            continue  # byte-level gap only: no schema marking exists at this bit
        if not covering:
            uncovered_mask |= 1 << bit
            mismatches.append({
                "kind": KIND_MISSING_RESERVED_BIT,
                "revision": rev,
                "offset": offset,
                "bit": bit,
                "message": (
                    f"CMIS {rev} lower byte {offset} bit {bit} is defined by the standard "
                    "but uncovered by any schema field"
                ),
            })
            bit_status = "mismatch"
        else:
            where = {"revision": rev, "offset": offset, "bit": bit}
            bit_status = _compare_all_covering(
                covering, expected, where, mismatches, rev, offset, bit
            )
            if schema_access == "unknown":
                unknown_mask |= 1 << bit

        compared_mask |= 1 << bit
        bits.append({
            "bit": bit,
            "field_name": covering[0].name if covering else None,
            "covering_fields": [f.name for f in covering],
            "covering_field_ids": [f.uid for f in covering],
            "schema_access": schema_access,
            "schema_change_source": (
                ("module" if schema_dyn else "host_or_neither") if schema_dyn is not None else None
            ),
            "standard_type": expected.get("standard_type"),
            "access_permission": expected.get("access"),
            "read_effect": expected.get("read_effect"),
            "authority": expected.get("authority"),
            "inference": expected.get("inference"),
            "effect_established": bool(expected.get("effect_established")),
            "status": bit_status,
        })

    distinct_effects = {(c.get("effect"), c.get("scope")) for c in byte_effect_candidates}
    if len(distinct_effects) == 1:
        first = byte_effect_candidates[0]
        byte_effect = {"effect": first["effect"], "scope": first["scope"],
                       "authority": first["authority"]}
    elif distinct_effects:
        byte_effect = {
            "effect": "unknown", "scope": "byte",
            "note": "constituent rows state conflicting byte-scoped effects",
        }

    if byte_effect is None:
        # CMIS 3.0/4.0 express the latched-flag clear-on-read in prose (the
        # "L-" convention / "Clear on Read" descriptions): the effect clears
        # the affected bit, not the whole byte as RO/COR does in 5.x.  Only
        # bits whose effect rests on a verified passage establish it; a
        # missing access-types passage never silently narrows a byte-scoped
        # clear into a bit-scoped one.
        latched = [
            b for b in bits
            if b.get("read_effect") == EFFECT_CLEAR_ON_READ and b.get("effect_established")
        ]
        if latched:
            byte_effect = {
                "effect": EFFECT_CLEAR_ON_READ,
                "scope": "bit",
                "authority": latched[0].get("authority"),
            }

    standard_bit_mask = 0
    for r in rows:
        if r.bit_lo is not None:
            for b in range(r.bit_lo, (r.bit_hi if r.bit_hi is not None else r.bit_lo) + 1):
                standard_bit_mask |= 1 << b

    return {
        "kind": "byte",
        "revision": rev,
        "page": "lower-memory",
        "offset": offset,
        "standard_bit_mask": standard_bit_mask,
        "byte_scoped_effect": byte_effect,
        "byte_effect_candidates": byte_effect_candidates,
        "unknown_constituents_required": unknown_constituents,
        "unknown_mask": unknown_mask,
        "uncovered_mask": uncovered_mask,
        "compared_mask": compared_mask,
        # Set by account_completeness (_qualify_byte), the one place that
        # decides whole-byte qualification.
        "whole_byte_qualified": None,
        "qualification": None,
        "bits": bits,
    }


def compare_cmis(
    schemas_dir: Path,
    standards_dir: Path | None,
    authority_report: dict[str, Any] | None,
    specific_revisions: list[str] | None = None,
    fields: list[SchemaField] | None = None,
    load_errors: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Compare CMIS schema markings against all applicable revisions."""
    revisions = list(specific_revisions or CMIS_REVISIONS)
    if fields is None:
        fields, load_errors = load_family_fields("cmis", schemas_dir)
    load_errors = list(load_errors or [])

    standard_files: list[dict[str, str]] = []
    mismatches: list[dict[str, Any]] = list(load_errors)
    stds: dict[str, ParsedStandard | None] = {}
    for rev in revisions:
        stds[rev] = _std_for_revision("cmis", rev, standards_dir, standard_files, mismatches)

    inventory: list[dict[str, Any]] = []

    expanded_fields = [
        f for f in fields
        if _page_ctx_of(f) == "lower"
        and any(f.byte_lo <= b <= f.byte_hi for b in CMIS_EXPANDED_BYTES)
    ]
    # A field only partly inside the expanded bytes is also compared as a
    # field entry, so its bytes outside them are never compared by nothing.
    general_fields = [
        f for f in fields
        if f not in expanded_fields
        or any(b not in CMIS_EXPANDED_BYTES for b in range(f.byte_lo, f.byte_hi + 1))
    ]

    # Marking errors are recorded once per field (all fields, expanded or not).
    marking_ok: dict[int, bool] = {}
    for field in fields:
        marking_ok[id(field)] = not _record_marking_errors(field, mismatches)

    byte2_fields = [f for f in fields if _page_ctx_of(f) == "lower" and f.byte_lo <= 2 <= f.byte_hi]
    cmis3 = stds.get("3.0")
    if cmis3 is not None and (byte2_fields or any(
        r.bit_lo is not None for r in _match_rows(cmis3, "lower", 2, None)
    )):
        entry = _interpreted_byte2_entry(
            "cmis3_management_byte2", cmis3, "3.0", byte2_fields, mismatches,
        )
        if entry is not None:
            inventory.append(entry)

    for rev in revisions:
        std = stds.get(rev)
        if std is None:
            continue  # recorded by _std_for_revision as missing_applicable_standard_comparison
        for offset in CMIS_EXPANDED_BYTES:
            entry = _cmis_expanded_byte_entry(
                std, rev, authority_report, offset, expanded_fields, mismatches
            )
            if entry is not None:
                inventory.append(entry)

    for field in general_fields:
        field_revs = revisions
        if _is_lower_byte2(field) and "3.0" in revisions:
            field_revs = [rev for rev in revisions if rev != "3.0"]
            # 3.0-only byte-2 fields are fully compared in the byte entry.
            if _applies_at(field, "3.0") and not any(_applies_at(field, rev) for rev in field_revs):
                continue
        inventory.append(_compare_field_entry(
            field, "cmis", field_revs, stds, authority_report,
            _cmis_row_expectation, mismatches, marking_ok[id(field)],
        ))

    if not inventory:
        mismatches.append({
            "kind": KIND_EMPTY_COMPARISON,
            "message": "No CMIS fields or bytes were compared",
        })

    return _finalize_comparison("cmis", schemas_dir, fields, load_errors, {
        "family": "cmis",
        "revisions_checked": revisions,
        "standard_files": standard_files,
        "compared_inventory": inventory,
        "mismatches": mismatches,
    })


# ---------------------------------------------------------------------------
# SFF-8636 comparison
# ---------------------------------------------------------------------------

SFF8636_EXPANDED_BYTES = tuple([2] + list(range(3, 22)))


def _sff8636_type_access(type_text: str | None) -> str | None:
    """Access stated by an SFF-8636 Type cell (None when it states none)."""
    t = norm_text(type_text).lower()
    if "write-only" in t:
        return "wo"
    if "read/write" in t:
        return "rw"
    if "read-only" in t:
        return "ro"
    return None


def _sff8636_row_expectation(
    std: ParsedStandard,
    rev: str,
    row: StdRow,
    report: dict[str, Any] | None,
    mismatches: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Derive the expected marking for one SFF-8636 standard row.

    A read effect may rest only on prose authority present in the parsed text:
    when the passage is missing the effect is downgraded to "unknown" and the
    passage error is recorded, never a silent "no read effect" claim.
    """
    # Byte-level access: the row's own Type cell; else the writable memory
    # blocks (Table 5-3) for every byte of the row; else the memory-map
    # overview rows (Tables 6-1/6-2) that state Read-Only/Read/Write for the
    # byte range.  A byte none of them types has no access authority: never
    # a default "ro" (the caller records no_standard_authority).
    access = _sff8636_type_access(row.type_text)
    no_access_reason: str | None = None
    if access is None:
        span = range(row.byte_lo, row.byte_hi + 1)
        writable = {std.writable_bytes.get((str(row.page_ctx), b)) for b in span}
        conflicted = [b for b in span if (str(row.page_ctx), b) in std.writable_conflicts]
        if conflicted:
            # Conflicting writable-block rows (recorded at ingest): no
            # authority, never a default or a row-order choice.
            no_access_reason = f"writable-block rows conflict for bytes {conflicted}"
        elif len(writable) == 1 and None not in writable:
            access = writable.pop()
        elif len(writable) > 1:
            no_access_reason = (
                f"writable-block map is mixed over bytes {row.byte_lo}-{row.byte_hi}"
            )
        else:
            overview = {
                _sff8636_type_access(r.type_text)
                for r in std.rows
                if r is not row and r.page_ctx == row.page_ctx
                and r.byte_lo <= row.byte_lo and row.byte_hi <= r.byte_hi
                and _sff8636_type_access(r.type_text) is not None
            }
            if len(overview) == 1:
                access = overview.pop()
            elif overview:
                no_access_reason = (
                    f"memory-map overview rows disagree ({sorted(overview)}) for bytes "
                    f"{row.byte_lo}-{row.byte_hi}"
                )
            else:
                no_access_reason = (
                    f"no Type cell, writable block or overview row types bytes "
                    f"{row.byte_lo}-{row.byte_hi}"
                )
    read_effect: str | None = None
    authority: dict[str, Any] = {
        "document": std.filename,
        "clause": f"{row.table_title or 'field table'} line {row.line}",
        "source_file": std.filename,
    }

    if row.is_reserved_name():
        # Reserved-fill is a write-side rule only: no read-effect contract, so
        # the read effect of reserved bits stays Unknown.
        access = "unknown"
        read_effect = "unknown"
        cit, err = _convention_citation("sff-8636", "reserved_fill", std, report, mismatches, rev)
        if err is None and cit is not None:
            authority = cit
        else:
            authority = {
                "document": std.filename,
                "clause": f"line {row.line}",
                "source_file": std.filename,
                "note": "reserved-fill note not found in the parsed text; read effect stays unknown",
            }
        return {
            "access": access, "read_effect": read_effect, "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
        }

    if access is None:
        # Untyped location: no access authority, so nothing is expected; the
        # field comparison records no_standard_authority and the expanded
        # byte builder only accepts an honest unknown.
        return {
            "access": None, "read_effect": None, "inference": None,
            "authority": {**authority, "note": no_access_reason},
            "standard_type": row.type_text or None,
            "reason": no_access_reason,
        }

    if 3 <= row.byte_lo <= 21:
        # Bytes 3-21 interrupt flags: latched, cleared by reading the bit.
        # Without the alarm-latch prose the effect is not established:
        # unknown, never a silent "no read effect" claim.
        cit, err = _convention_citation("sff-8636", "alarm_latch", std, report, mismatches, rev)
        if err is None and cit is not None:
            read_effect = EFFECT_CLEAR_ON_READ
            authority = cit
        else:
            read_effect = "unknown"
    if row.byte_lo == 2 and row.bit_lo is not None and row.bit_lo <= 0 <= (
        row.bit_hi if row.bit_hi is not None else row.bit_lo
    ):
        # Data_Not_Ready: its read acknowledges the startup interrupt.  The
        # receipt does not require the byte-2 read effect to be None and does
        # not assert that other pending interrupts are cleared.
        cit, err = _convention_citation("sff-8636", "startup_ack", std, report, mismatches, rev)
        if err is None and cit is not None:
            read_effect = EFFECT_ACK_STARTUP
            authority = cit
        else:
            read_effect = "unknown"

    return {
        "access": access,
        "read_effect": read_effect,
        "inference": None,
        "authority": authority,
        "standard_type": row.type_text or None,
    }


def _sff8636_expanded_byte_entry(
    std: ParsedStandard,
    rev: str,
    report: dict[str, Any] | None,
    offset: int,
    schema_fields: list[SchemaField],
    mismatches: list[dict[str, Any]],
) -> dict[str, Any] | None:
    rows = _dedupe_rows(_match_rows(std, "lower", offset, None))
    if not rows:
        # A mandated expanded byte with no standard rows is an error, never a
        # silently dropped comparison: the schema fields touching it are
        # routed through the general field path by the caller.
        mismatches.append({
            "kind": KIND_NO_STANDARD_AUTHORITY,
            "revision": rev,
            "offset": offset,
            "message": (
                f"SFF-8636 byte {offset} is a mandated comparison location but the parsed "
                "standard yields no rows for it; its schema markings have no standard "
                "authority"
            ),
        })
        return None

    bits: list[dict[str, Any]] = []
    unknown_constituents: list[int] = []
    unknown_mask = 0
    uncovered_mask = 0
    compared_mask = 0
    byte_effect: dict[str, Any] | None = None

    if offset == 2:
        cit, err = _convention_citation(
            "sff-8636", "startup_ack", std, report, mismatches, rev
        )
        if err is not None or cit is None:
            mismatches.append({
                "kind": KIND_OMITTED_BYTE_EFFECT,
                "revision": rev,
                "offset": 2,
                "message": (
                    "SFF-8636 byte 2 must carry the AcknowledgeStartupInterrupt byte-scoped "
                    "effect; the startup-interrupt prose was not found in the parsed standard"
                ),
            })
        else:
            byte_effect = {
                "effect": EFFECT_ACK_STARTUP,
                "scope": "bit read of Data_Not_Ready (Byte 2)",
                "asserts_other_pending_interrupts_cleared": False,
                "authority": cit,
            }
    elif 3 <= offset <= 21:
        cit, err = _convention_citation(
            "sff-8636", "alarm_latch", std, report, mismatches, rev
        )
        if err is None and cit is not None:
            byte_effect = {
                "effect": EFFECT_ALARM_LATCH,
                "scope": "bit",
                "authority": cit,
            }
        else:
            # A missing alarm-latch passage is never converted into an
            # affirmative "no read effect": the byte-scoped effect stays
            # unknown, and the passage error reaches the receipt.
            byte_effect = {
                "effect": "unknown",
                "scope": "bit",
                "authority": {
                    "document": std.filename,
                    "source_file": std.filename,
                    "note": "alarm-latch passage not found in the parsed text",
                },
            }

    for bit in range(8):
        row = _select_bit_row(
            rows, bit, mismatches, {"revision": rev, "offset": offset}
        )
        if row is None:
            # No standard row defines this bit; a schema marking there would
            # be compared by nothing: an error.
            covering = _covering_fields(schema_fields, offset, bit, rev)
            if covering:
                mismatches.append({
                    "kind": KIND_NO_STANDARD_AUTHORITY,
                    "revision": rev, "offset": offset, "bit": bit,
                    "fields": [f.name for f in covering],
                    "message": (
                        f"Schema marks SFF-8636 byte {offset} bit {bit} but the standard's "
                        "tables define no row for it; the marking has no standard authority"
                    ),
                })
            continue  # not appended: an uncompared bit blocks qualification
        # A bit is only "defined at bit level" when a bit-scoped row covers
        # it; whole-byte overview rows define the byte, not each bit, so an
        # uncovered bit under byte-level coverage is a byte gap (no schema
        # marking exists there to compare), not a missing-bit comparison
        # error - but it still blocks whole-byte qualification.
        bit_defined = any(
            r.bit_lo is not None
            and r.bit_lo <= bit <= (r.bit_hi if r.bit_hi is not None else r.bit_lo)
            for r in rows
        )
        expected = _sff8636_row_expectation(std, rev, row, report, mismatches)
        covering = _covering_fields(schema_fields, offset, bit, rev)
        # covering[0] only labels the record: every covering field is
        # compared below and a disagreeing overlap is its own error.
        schema_access = covering[0].access if covering else "uncovered"
        schema_dyn = covering[0].is_dynamic if covering else None

        if expected.get("read_effect") == "unknown":
            unknown_constituents.append(bit)

        bit_status = "conformant"
        if not covering and not bit_defined:
            continue  # byte-level gap only: no schema marking exists at this bit
        if not covering:
            uncovered_mask |= 1 << bit
            mismatches.append({
                "kind": KIND_MISSING_RESERVED_BIT,
                "revision": rev, "offset": offset, "bit": bit,
                "message": (
                    f"SFF-8636 byte {offset} bit {bit} is defined by the standard "
                    "but uncovered by any schema field"
                ),
            })
            bit_status = "mismatch"
        else:
            where = {"revision": rev, "offset": offset, "bit": bit}
            bit_status = _compare_all_covering(
                covering, expected, where, mismatches, rev, offset, bit
            )
            if schema_access == "unknown":
                unknown_mask |= 1 << bit

        compared_mask |= 1 << bit
        bits.append({
            "bit": bit,
            "field_name": covering[0].name if covering else None,
            "covering_fields": [f.name for f in covering],
            "covering_field_ids": [f.uid for f in covering],
            "schema_access": schema_access,
            "schema_change_source": (
                ("module" if schema_dyn else "host_or_neither") if schema_dyn is not None else None
            ),
            "standard_type": row.type_text or None,
            "access_permission": expected.get("access"),
            "read_effect": expected.get("read_effect"),
            "authority": expected.get("authority"),
            "inference": expected.get("inference"),
            # A known effect in this family is only ever set from a verified
            # convention citation (see the row expectation).
            "effect_established": expected.get("read_effect") not in (None, "unknown"),
            "status": bit_status,
        })

    # Without a recorded byte-2 interpretation, acknowledging startup must
    # not hide any of bits 3-7: their independent read effects stay Unknown.
    if byte_effect is not None and byte_effect.get("effect") == EFFECT_ACK_STARTUP:
        for bit in unknown_constituents:
            rec = next((b for b in bits if b["bit"] == bit), None)  # bit indices are unique
            if rec is not None and rec["schema_access"] not in ("unknown", "uncovered", None):
                mismatches.append({
                    "kind": KIND_HIDDEN_UNKNOWN,
                    "revision": rev, "offset": offset, "bit": bit,
                    "message": (
                        f"Byte {offset} carries {EFFECT_ACK_STARTUP} while constituent bit "
                        f"{bit} is marked known; the standard leaves its read effect Unknown"
                    ),
                })

    standard_bit_mask = 0
    for r in rows:
        if r.bit_lo is not None:
            for b in range(r.bit_lo, (r.bit_hi if r.bit_hi is not None else r.bit_lo) + 1):
                standard_bit_mask |= 1 << b

    return {
        "kind": "byte",
        "revision": rev,
        "page": "lower-memory",
        "offset": offset,
        "standard_bit_mask": standard_bit_mask,
        "byte_scoped_effect": byte_effect,
        "unknown_constituents_required": unknown_constituents,
        "unknown_mask": unknown_mask,
        "uncovered_mask": uncovered_mask,
        "compared_mask": compared_mask,
        # Set by account_completeness (_qualify_byte).
        "whole_byte_qualified": None,
        "qualification": None,
        "bits": bits,
    }


def _sff8636_byte_only_revisions(fields: list[SchemaField], declared_rev: str) -> list[str]:
    supported = (*_SFF8636_LINEAGE, "2.11", "2.12")
    if declared_rev in ("2.11", "2.12") and any(
        _is_lower_byte2(f) and _interpretation_provenance(_field_at(f, rev)) is not None
        for f in fields for rev in supported if _applies_at(f, rev)
    ):
        return [rev for rev in supported if rev != declared_rev]
    return []


def compare_sff8636(
    schemas_dir: Path,
    standards_dir: Path | None,
    authority_report: dict[str, Any] | None,
    specific_revision: str | None = None,
    fields: list[SchemaField] | None = None,
    load_errors: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Compare SFF-8636 schema markings against the declared revision."""
    index_data = _load_yaml(schemas_dir / "sff-8636" / "_index.yaml") or {}
    schema_declared = str((index_data.get("spec") or {}).get("revision", "")).strip()
    if not schema_declared and not specific_revision:
        raise InputError(
            "sff-8636 schema index declares no revision; the applicable standard cannot be resolved"
        )
    declared_rev = specific_revision or schema_declared
    mismatches_pre: list[dict[str, Any]] = []
    if specific_revision and schema_declared and specific_revision != schema_declared:
        # A caller-supplied revision must not launder the schema's own
        # declaration: the override is recorded as an error, and the 2.11
        # refusal below is still keyed on the schema-declared revision.
        mismatches_pre.append({
            "kind": KIND_BORROWING,
            "revision": schema_declared,
            "message": (
                f"Caller-specified revision {specific_revision!r} overrides the "
                f"schema-declared revision {schema_declared!r}; an override is never "
                "an unrecorded replacement of the applicable standard"
            ),
        })

    if fields is None:
        fields, load_errors = load_family_fields("sff-8636", schemas_dir)
    load_errors = list(load_errors or [])

    standard_files: list[dict[str, str]] = []
    mismatches: list[dict[str, Any]] = list(load_errors) + mismatches_pre
    revisions = [declared_rev]

    std = _std_for_revision("sff-8636", declared_rev, standards_dir, standard_files, mismatches)

    # The cached 2.12 text does not establish schema-advertised 2.11
    # applicability: no receipt may claim that comparison complete without
    # actual 2.11 authority or an explicitly reviewed revision migration.
    # Keyed on the schema-declared revision, so a caller override cannot
    # bypass the refusal.
    refused_rev = schema_declared or declared_rev
    if refused_rev == "2.11" and (std is None or declared_rev != schema_declared) \
            and standards_dir is not None:
        rev212 = STANDARD_FILENAMES.get(("sff-8636", "2.12"))
        if rev212 and (standards_dir / rev212).is_file():
            mismatches.append({
                "kind": KIND_CLAIM_211,
                "revision": "2.11",
                "message": (
                    "Schema declares revision 2.11 but only the Rev 2.12 parsed text exists; "
                    "the cached 2.12 text does not establish 2.11 applicability and no "
                    "revision migration has been reviewed"
                ),
            })

    byte2_fields = [f for f in fields if _page_ctx_of(f) == "lower" and f.byte_lo <= 2 <= f.byte_hi]
    byte_only_revisions = _sff8636_byte_only_revisions(fields, declared_rev)

    inventory: list[dict[str, Any]] = []
    stds = {declared_rev: std}

    if std is not None:
        # Expanded bytes the parsed standard has no rows for: each records a
        # no-standard-authority error, and the schema fields touching them
        # are routed through the general field path so their markings are
        # compared (never silently dropped with the byte entry).
        bytes_without_rows = {
            offset for offset in SFF8636_EXPANDED_BYTES
            if not _dedupe_rows(_match_rows(std, "lower", offset, None))
        }
        expanded_fields = [
            f for f in fields
            if _page_ctx_of(f) == "lower"
            and any(
                f.byte_lo <= b <= f.byte_hi
                for b in SFF8636_EXPANDED_BYTES if b not in bytes_without_rows
            )
        ]
        # A field only partly inside the bit-expanded bytes is also compared
        # as a field entry, so its other bytes are never compared by nothing.
        general_fields = [
            f for f in fields
            if f not in expanded_fields
            or any(
                b not in SFF8636_EXPANDED_BYTES or b in bytes_without_rows
                for b in range(f.byte_lo, f.byte_hi + 1)
            )
        ]

        for field in fields:
            _record_marking_errors(field, mismatches)

        for offset in SFF8636_EXPANDED_BYTES:
            if offset == 2 and byte_only_revisions and declared_rev in ("2.11", "2.12"):
                entry = _interpreted_byte2_entry(
                    "sff8636_startup_byte2", std, declared_rev, byte2_fields, mismatches,
                )
                if entry is not None:
                    inventory.append(entry)
                continue
            entry = _sff8636_expanded_byte_entry(
                std, declared_rev, authority_report, offset, expanded_fields, mismatches
            )
            if entry is not None:
                inventory.append(entry)

        for field in general_fields:
            inventory.append(_compare_field_entry(
                field, "sff-8636", revisions, stds, authority_report,
                _sff8636_row_expectation, mismatches, True,
            ))

    supplemental_stds = {declared_rev: std}
    for rev in byte_only_revisions:
        lineage = rev in _SFF8636_LINEAGE
        source_rev = "2.12" if lineage else rev
        if source_rev not in supplemental_stds:
            source_path = (standards_dir / STANDARD_FILENAMES["sff-8636", source_rev]
                           if standards_dir is not None else None)
            source_std = (parse_standard_file(source_path, "sff-8636")
                          if source_path is not None and source_path.is_file() else None)
            supplemental_stds[source_rev] = source_std
            if source_std is not None:
                # Do not claim a full comparison, or report parse errors for
                # unrelated bytes of this supplemental primary source.
                standard_files.append({"revision": source_rev, "file": source_std.filename,
                                       "sha256": source_std.sha256, "scope": "lower byte 2"})
        source_std = supplemental_stds[source_rev]
        if source_std is None:
            mismatches.append({"kind": KIND_MISSING_STANDARD, "revision": rev, "offset": 2,
                               "message": f"SFF-8636 lower byte 2 requires Rev {source_rev} parsed text"})
            continue
        entry = _interpreted_byte2_entry(
            "sff8636_startup_byte2_lineage" if lineage else "sff8636_startup_byte2",
            source_std, rev, byte2_fields, mismatches,
        )
        if entry is not None:
            inventory.append(entry)

    if not inventory and not any(m.get("kind") in (KIND_CLAIM_211, KIND_BORROWING) for m in mismatches):
        mismatches.append({
            "kind": KIND_EMPTY_COMPARISON,
            "message": "No SFF-8636 fields or bytes were compared",
        })

    return _finalize_comparison("sff-8636", schemas_dir, fields, load_errors, {
        "family": "sff-8636",
        "revisions_checked": revisions,
        **({"byte_only_revisions": byte_only_revisions} if byte_only_revisions else {}),
        "declared_revision": schema_declared or declared_rev,
        "revision_override": specific_revision if (specific_revision and specific_revision != schema_declared) else None,
        "standard_files": standard_files,
        "compared_inventory": inventory,
        "mismatches": mismatches,
    })


# ---------------------------------------------------------------------------
# SFF-8472 comparison
# ---------------------------------------------------------------------------

SFF8472_EXPANDED_BYTES = (110, 111, 112, 113, 116, 117)


def _sff8472_row_expectation(
    std: ParsedStandard,
    rev: str,
    row: StdRow,
    report: dict[str, Any] | None,
    mismatches: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Derive the expected marking for one SFF-8472 standard row.

    Expectations rest only on passages present in the parsed text: when a
    convention passage is missing, the expectation it would establish is not
    fabricated, and the passage error is recorded into ``mismatches``.
    """
    desc = norm_text(row.desc).lower()
    authority: dict[str, Any] = {
        "document": std.filename,
        "clause": f"{row.table_title or 'field table'} line {row.line}",
        "source_file": std.filename,
    }

    if row.is_reserved_name():
        return {
            "access": "unknown", "read_effect": "unknown", "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
        }
    if "read/write bit" in desc:
        # Per-bit RW controls (e.g. Soft TX Disable Select, Soft Rate_Select).
        # The access rests on the row's own "Read/write bit" text.  A read
        # effect is recorded only for byte 110, where the S:8.10 passage
        # ("the bits remain readable and writable") is about these very bits
        # (3 and 6) - the same recorded inference as byte 110's state bits.
        # Elsewhere the read effect stays unestablished (None): never a
        # default "none", and it blocks whole-byte qualification.
        cit, err = _convention_citation("sff-8472", "enhanced_options", std, report, mismatches, rev)
        if err is None and cit is not None:
            authority = cit
            if row.byte_lo == 110:
                return {
                    "access": "rw", "read_effect": "none",
                    "inference": (
                        "byte 110 control bits remain readable (S:8.10); no primary clause "
                        "states a read effect, so a side-effect-free read is an inference"
                    ),
                    "authority": authority, "standard_type": row.type_text or None,
                }
        return {
            "access": "rw", "read_effect": None, "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
        }
    if row.byte_lo in (112, 113, 116, 117):
        # S:9.9: the flags may be latched or nonlatched, implementation
        # specific - the read effect stays unknown.
        cit, err = _convention_citation("sff-8472", "latched_flags", std, report, mismatches, rev)
        if err is None and cit is not None:
            authority = cit
            return {
                "access": "ro", "read_effect": "unknown", "inference": None,
                "authority": authority, "standard_type": row.type_text or None,
            }
        # Without the S:9.9 passage neither readability nor the read effect
        # is established for these bytes: no fabricated expectation.
        return {
            "access": None, "read_effect": None, "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
            "reason": "latched-flags passage not found; no RO/RW or read-effect authority",
        }
    if row.byte_lo == 110:
        cit, err = _convention_citation("sff-8472", "enhanced_options", std, report, mismatches, rev)
        if err is None and cit is not None:
            return {
                "access": "ro", "read_effect": "none",
                "inference": (
                    "byte 110 bits are state/control bits that remain readable; no primary "
                    "clause states a read effect, so a side-effect-free read is an inference "
                    "from the per-bit definitions and the enhanced-options prose"
                ),
                "authority": cit, "standard_type": row.type_text or None,
            }
        return {
            "access": None, "read_effect": None, "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
            "reason": "enhanced-options passage not found; no RO/RW or read-effect authority",
        }
    # No RO/RW or read-effect authority in the parsed tables for this location.
    return {
        "access": None, "read_effect": None, "inference": None,
        "authority": authority, "standard_type": row.type_text or None,
        "reason": "no RO/RW or read-effect authority in the parsed tables for this location",
    }


def _sff8472_expanded_byte_entry(
    std: ParsedStandard,
    rev: str,
    report: dict[str, Any] | None,
    offset: int,
    schema_fields: list[SchemaField],
    mismatches: list[dict[str, Any]],
) -> dict[str, Any] | None:
    rows = _dedupe_rows(_match_rows(std, "a2h", offset, None))
    if not rows:
        # A mandated expanded byte with no standard rows is an error, never a
        # silently dropped comparison: the schema fields touching it are
        # compared as field entries by the caller.
        mismatches.append({
            "kind": KIND_NO_STANDARD_AUTHORITY,
            "revision": rev,
            "offset": offset,
            "message": (
                f"SFF-8472 A2h byte {offset} is a mandated comparison location but the "
                "parsed standard yields no rows for it; its schema markings have no "
                "standard authority"
            ),
        })
        return None

    bits: list[dict[str, Any]] = []
    unknown_constituents: list[int] = []
    unknown_mask = 0
    uncovered_mask = 0
    compared_mask = 0

    for bit in range(8):
        row = _select_bit_row(
            rows, bit, mismatches, {"revision": rev, "offset": offset}
        )
        if row is None:
            # No standard row defines this bit; a schema marking there would
            # be compared by nothing: an error.
            covering = _covering_fields(schema_fields, offset, bit, rev)
            if covering:
                mismatches.append({
                    "kind": KIND_NO_STANDARD_AUTHORITY,
                    "revision": rev, "offset": offset, "bit": bit,
                    "fields": [f.name for f in covering],
                    "message": (
                        f"Schema marks SFF-8472 A2h byte {offset} bit {bit} but the "
                        "standard's tables define no row for it; the marking has no "
                        "standard authority"
                    ),
                })
            continue  # not appended: an uncompared bit blocks qualification
        # A bit is only "defined at bit level" when a bit-scoped row covers
        # it; whole-byte overview rows define the byte, not each bit, so an
        # uncovered bit under byte-level coverage is a byte gap (no schema
        # marking exists there to compare), not a missing-bit comparison
        # error - but it still blocks whole-byte qualification.
        bit_defined = any(
            r.bit_lo is not None
            and r.bit_lo <= bit <= (r.bit_hi if r.bit_hi is not None else r.bit_lo)
            for r in rows
        )
        expected = _sff8472_row_expectation(std, rev, row, report, mismatches)
        covering = _covering_fields(schema_fields, offset, bit, rev)
        # covering[0] only labels the record: every covering field is
        # compared below and a disagreeing overlap is its own error.
        schema_access = covering[0].access if covering else "uncovered"
        schema_dyn = covering[0].is_dynamic if covering else None

        if expected.get("read_effect") == "unknown":
            unknown_constituents.append(bit)

        bit_status = "conformant"
        if not covering and not bit_defined:
            continue  # byte-level gap only: no schema marking exists at this bit
        if not covering:
            uncovered_mask |= 1 << bit
            mismatches.append({
                "kind": KIND_MISSING_RESERVED_BIT,
                "revision": rev, "offset": offset, "bit": bit,
                "message": (
                    f"SFF-8472 A2h byte {offset} bit {bit} is defined by the standard "
                    "but uncovered by any schema field"
                ),
            })
            bit_status = "mismatch"
        else:
            where = {"revision": rev, "offset": offset, "bit": bit}
            bit_status = _compare_all_covering(
                covering, expected, where, mismatches, rev, offset, bit
            )
            if schema_access == "unknown":
                unknown_mask |= 1 << bit

        compared_mask |= 1 << bit
        bits.append({
            "bit": bit,
            "field_name": covering[0].name if covering else None,
            "covering_fields": [f.name for f in covering],
            "covering_field_ids": [f.uid for f in covering],
            "schema_access": schema_access,
            "schema_change_source": (
                ("module" if schema_dyn else "host_or_neither") if schema_dyn is not None else None
            ),
            "standard_type": row.type_text or None,
            "access_permission": expected.get("access"),
            "read_effect": expected.get("read_effect"),
            "authority": expected.get("authority"),
            "inference": expected.get("inference"),
            # A known effect in this family is only ever set from a verified
            # convention citation (see the row expectation).
            "effect_established": expected.get("read_effect") not in (None, "unknown"),
            "status": bit_status,
        })

    # Mixed-access expansion: any expanded byte that defines RW bits is not
    # generated bit coverage by a whole-byte schema field.
    covering_whole = [
        f for f in schema_fields
        if f.byte_lo <= offset <= f.byte_hi and f.bit_lo is None
    ]
    rw_bits = [b["bit"] for b in bits if b["access_permission"] == "rw"]
    if covering_whole and rw_bits:
        mismatches.append({
            "kind": KIND_MIXED_ACCESS,
            "revision": rev,
            "offset": offset,
            "message": (
                f"Schema models A2h byte {offset} as a whole-byte field but the standard "
                f"defines mixed access (RW bits {rw_bits}); per-bit expansion is required"
            ),
        })

    standard_bit_mask = 0
    for r in rows:
        if r.bit_lo is not None:
            for b in range(r.bit_lo, (r.bit_hi if r.bit_hi is not None else r.bit_lo) + 1):
                standard_bit_mask |= 1 << b

    # Byte-scoped effect: derived from the standard, never an unmeasured
    # literal.  The latched-flag bytes carry the S:9.9 implementation-
    # specific statement; byte 110's side-effect-free read is the recorded
    # enhanced-options inference; a byte whose constituents are unknown, or
    # whose bits were never compared, never asserts "no effect".
    if offset in (112, 113, 116, 117):
        cit, err = _convention_citation(
            "sff-8472", "latched_flags", std, report, mismatches, rev
        )
        if err is None and cit is not None:
            byte_effect = {
                "effect": "unknown", "scope": "byte", "authority": cit,
                "note": "S:9.9: flag latching is implementation specific; the "
                        "whole-byte read effect is unknown",
            }
        else:
            byte_effect = {
                "effect": "unknown", "scope": "byte",
                "authority": {
                    "document": std.filename, "source_file": std.filename,
                    "note": "latched-flags passage not found in the parsed text",
                },
            }
    elif len(bits) == 8 and all(
        b.get("read_effect") == "none"
        and isinstance(b.get("authority"), dict) and b["authority"].get("source_file")
        for b in bits
    ):
        # All eight constituent bits carry a "none" read effect, each with a
        # cited standard source: only then is "none" recorded for the byte.
        # The byte record cites the first; each bit keeps its own.
        byte_effect = {
            "effect": "none", "scope": "byte",
            "authority": bits[0]["authority"],
        }
        inference = next((b.get("inference") for b in bits if b.get("inference")), None)
        if inference:
            byte_effect["inference"] = inference
    else:
        # A missing, uncompared, Unknown or unestablished (None) constituent
        # read effect: the byte effect stays unknown, never a default "none".
        byte_effect = {
            "effect": "unknown", "scope": "byte",
            "note": (
                "no constituent bit was compared" if not bits else
                "not every constituent bit has an established read effect"
            ),
        }
        if bits:
            byte_effect["authority"] = next(
                (b["authority"] for b in bits if b.get("authority")), None
            )

    return {
        "kind": "byte",
        "revision": rev,
        "page": "page-a2h-diagnostics-base",
        "offset": offset,
        "standard_bit_mask": standard_bit_mask,
        "byte_scoped_effect": byte_effect,
        "unknown_constituents_required": unknown_constituents,
        "unknown_mask": unknown_mask,
        "uncovered_mask": uncovered_mask,
        "compared_mask": compared_mask,
        # Set by account_completeness (_qualify_byte).
        "whole_byte_qualified": None,
        "qualification": None,
        "bits": bits,
    }


def compare_sff8472(
    schemas_dir: Path,
    standards_dir: Path | None,
    authority_report: dict[str, Any] | None,
    fields: list[SchemaField] | None = None,
    load_errors: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Compare SFF-8472 schema markings against Rev 12.5a."""
    rev = "12.5a"
    if fields is None:
        fields, load_errors = load_family_fields("sff-8472", schemas_dir)
    load_errors = list(load_errors or [])

    standard_files: list[dict[str, str]] = []
    mismatches: list[dict[str, Any]] = list(load_errors)
    std = _std_for_revision("sff-8472", rev, standards_dir, standard_files, mismatches)
    stds = {rev: std}

    inventory: list[dict[str, Any]] = []

    if std is not None:
        expanded_fields = [
            f for f in fields
            if _page_ctx_of(f) == "a2h"
            and any(f.byte_lo <= b <= f.byte_hi for b in SFF8472_EXPANDED_BYTES)
        ]

        for field in fields:
            _record_marking_errors(field, mismatches)

        for offset in SFF8472_EXPANDED_BYTES:
            entry = _sff8472_expanded_byte_entry(
                std, rev, authority_report, offset, expanded_fields, mismatches
            )
            if entry is not None:
                inventory.append(entry)

        # Every field - expanded-byte or not - is also compared as a field
        # entry, so the expanded A2h fields' markings are compared on every
        # axis the other families compare (access and effect, per-revision
        # citations, authority) and the receipt validator's field rules apply
        # to them; the bit-expanded byte entries are the read-readiness view.
        for field in fields:
            inventory.append(_compare_field_entry(
                field, "sff-8472", [rev], stds, authority_report,
                _sff8472_row_expectation, mismatches, True,
            ))

    if not inventory:
        mismatches.append({
            "kind": KIND_EMPTY_COMPARISON,
            "message": "No SFF-8472 fields or bytes were compared",
        })

    return _finalize_comparison("sff-8472", schemas_dir, fields, load_errors, {
        "family": "sff-8472",
        "revisions_checked": [rev],
        "declared_revision": rev,
        "standard_files": standard_files,
        "compared_inventory": inventory,
        "mismatches": mismatches,
    })


# ---------------------------------------------------------------------------
# Completeness accounting: the one place a comparison becomes a passing result
# ---------------------------------------------------------------------------

# Per family: the page context and offsets the comparators bit-expand.
EXPANDED_BYTES = {
    "cmis": ("lower", CMIS_EXPANDED_BYTES),
    "sff-8636": ("lower", SFF8636_EXPANDED_BYTES),
    "sff-8472": ("a2h", SFF8472_EXPANDED_BYTES),
}

# Bit-record statuses that mean "compared" (a mismatch is already an error).
_COMPARED = ("conformant", "mismatch")


def byte_qualification_blockers(entry: dict[str, Any], mismatches: list[dict[str, Any]]) -> list[str]:
    """Why a byte entry may not be qualified for a whole-byte host read.

    Invariant 5: all eight constituent bits present and compared, each with
    an established access permission and an established, compatible read
    effect (none Unknown), every constituent conformant, no Unknown schema
    marking, and no recorded mismatch on the byte. The startup acknowledgment
    can qualify only with the recorded byte-2 interpretation and still changes
    module state. An empty list means qualified for the recorded read effect.
    """
    reasons: list[str] = []
    bits = [b for b in entry.get("bits") or [] if isinstance(b, dict)]
    seen = {b.get("bit") for b in bits}
    if seen != set(range(8)):
        reasons.append(f"uncompared constituent bits {sorted(set(range(8)) - seen)}")
    for b in bits:
        n = b.get("bit")
        if b.get("status") != "conformant":
            reasons.append(f"bit {n} comparison status is {b.get('status')!r}")
        if b.get("schema_access") in (None, "uncovered", "unknown"):
            reasons.append(f"bit {n} schema marking is {b.get('schema_access')!r}")
        if b.get("access_permission") in (None, "unknown"):
            reasons.append(f"bit {n} has no established access permission")
        if b.get("read_effect") in (None, "unknown") or not b.get("effect_established"):
            reasons.append(f"bit {n} has no established read effect")
        auth = b.get("authority")
        if not (isinstance(auth, dict) and auth.get("source_file")):
            reasons.append(f"bit {n} cites no standard source")
    effect = entry.get("byte_scoped_effect")
    if isinstance(effect, dict):
        if effect.get("effect") == EFFECT_ACK_STARTUP:
            key = (effect.get("authority") or {}).get("interpretation")
            rule = INTERPRETATIONS.get(key) if isinstance(key, str) else None
            if not (rule and rule["family"] == "sff-8636"
                    and entry.get("revision") in rule["applies"]
                    and entry.get("offset") == rule["offset"] and entry.get("page") == rule["page"]
                    and effect.get("scope") == "byte"
                    and effect.get("asserts_other_pending_interrupts_cleared") is False
                    and all(b.get("read_effect") == EFFECT_ACK_STARTUP
                            and b.get("inference") == rule["inference"] for b in bits)):
                reasons.append("the byte carries an unqualified startup acknowledgment")
        elif effect.get("effect") in (None, "unknown"):
            reasons.append("the byte-scoped read effect is unknown")
    if entry.get("uncovered_mask") or entry.get("unknown_mask"):
        reasons.append("the byte has uncovered or Unknown constituent masks")
    rev, off = entry.get("revision"), entry.get("offset")
    if any(m.get("revision") == rev and m.get("offset") == off for m in mismatches):
        reasons.append("a mismatch is recorded on the byte")
    return reasons


def _qualify_byte(entry: dict[str, Any], mismatches: list[dict[str, Any]]) -> None:
    """Set the whole-byte qualification of one byte entry (invariant 5)."""
    blockers = byte_qualification_blockers(entry, mismatches)
    qualified = not blockers
    inference = qualified and any(b.get("inference") for b in entry.get("bits") or [])
    entry["whole_byte_qualified"] = qualified
    entry["qualification"] = {
        "readiness": (
            "qualified_with_inference" if inference
            else "qualified" if qualified else "blocked"
        ),
        "requester": "host_read",
        "reason": (
            "all eight constituent bits compared and conformant, each with an "
            "established access permission and read effect"
            if qualified else
            "; ".join(dict.fromkeys(blockers)) + "; an honestly Unknown marking "
            "conforms but cannot establish safe readiness"
        ),
    }


def account_completeness(
    family: str,
    schemas_dir: Path,
    fields: list[SchemaField],
    load_errors: list[dict[str, Any]],
    res: dict[str, Any],
) -> list[dict[str, Any]]:
    """Completeness accounting (round 4): the receipt passes only if it holds.

    Every invariant is checked here, once, against the compared inventory -
    not at the individual skip sites - and every violation is returned as an
    error that the caller adds before the status is set:

    1. Input accounting: every field entry the hashed schema closure declares
       is loaded or reported by a load error, nothing is loaded that the
       closure does not declare, unsupported forms (nested references,
       per-revision overrides) fail explicitly, every loaded occurrence
       reaches the inventory, and at least one field is compared.
    2. Applicability: a field is excluded at a revision only by its own
       since/until; otherwise each (field, revision) cell must be compared,
       or it is unresolved_at_applicable_revision.
    3. No default authority: a known read effect (bit or byte) cites a
       standard source; a byte "none" effect needs eight established "none"
       constituents.
    4. No order-dependent resolution: conflicting template definitions,
       byte-scoped effects or overlapping schema markings are errors.
    5. Whole-byte qualification is decided here (_qualify_byte).
    """
    violations: list[dict[str, Any]] = []
    mismatches = res.get("mismatches") or []
    inventory = res.get("compared_inventory") or []
    revisions = list(res.get("revisions_checked") or [])
    byte_only_revisions = (
        _sff8636_byte_only_revisions(fields, revisions[0])
        if family == "sff-8636" and len(revisions) == 1 else []
    )
    for rev in byte_only_revisions:
        if rev not in (res.get("byte_only_revisions") or []):
            violations.append({"kind": KIND_MISSING_STANDARD, "revision": rev, "offset": 2,
                               "message": "Missing SFF-8636 byte-only revision coverage"})

    def field_revisions(field: SchemaField) -> list[str]:
        return revisions + byte_only_revisions if _is_lower_byte2(field) else revisions

    # -- 1. input accounting ---------------------------------------------
    decls = schema_declarations(family, schemas_dir)
    violations.extend(decls["errors"])
    declared = decls["declared"]
    reported_decl = {e.get("decl") for e in load_errors if e.get("decl")}
    reported_file = {e.get("decl_file") for e in load_errors if e.get("decl_file")}
    loaded_decl = {f.decl for f in fields}
    for key, d in sorted(declared.items()):
        if key in loaded_decl or key in reported_decl or d["file"] in reported_file \
                or any(pg in reported_file for pg in d["pages"]):
            continue
        violations.append({
            "kind": KIND_UNACCOUNTED_INPUT, "decl": key, "field": d.get("name"),
            "message": (
                f"Schema entry {key} ({d.get('name')!r}) is declared in the hashed closure "
                "but was neither loaded nor reported; it would never be compared"
            ),
        })
    for key in sorted(loaded_decl - set(declared)):
        violations.append({
            "kind": KIND_UNACCOUNTED_INPUT, "decl": key,
            "message": f"Loaded field {key} is not declared by the hashed schema closure",
        })
    # Occurrence identity must be injective: a page listed twice in the
    # index includes (or a fragment twice in one page's field_includes)
    # loads the same occurrence twice under one uid, which the set-based
    # checks above cannot see.  A duplicated include is an error.
    uid_count: dict[str, int] = {}
    for f in fields:
        uid_count[f.uid] = uid_count.get(f.uid, 0) + 1
    for uid in sorted(u for u, n in uid_count.items() if n > 1):
        f = next(x for x in fields if x.uid == uid)
        violations.append({
            "kind": KIND_UNACCOUNTED_INPUT, "decl": f.decl, "field_id": uid,
            "field": f.name, "occurrences": uid_count[uid],
            "message": (
                f"Field occurrence {uid} ({f.name!r}) is loaded {uid_count[uid]} times: "
                "its page or fragment is included more than once; a duplicated include "
                "is an unsupported schema form"
            ),
        })
    for key in sorted({f.decl for f in fields if f.overrides and not _byte2_changes_supported(f)}):
        f = next(x for x in fields if x.decl == key)
        violations.append({
            "kind": KIND_UNACCOUNTED_INPUT, "decl": key, "field": f.name,
            "message": (
                f"Field {f.name!r} carries per-revision overrides {f.overrides}; this tool "
                "does not resolve them (unsupported schema form), so its marking cannot be "
                "compared per revision"
            ),
        })

    # -- 4. order-dependent resolution: templates ---------------------------
    for name, defs in sorted(template_definitions(family, schemas_dir).items()):
        bodies = {json.dumps(d["body"], sort_keys=True, default=str) for d in defs}
        if len(bodies) > 1:
            violations.append({
                "kind": KIND_CONFLICTING_AUTHORITY, "template": name,
                "sources": [d["source"] for d in defs],
                "message": (
                    f"Template {name!r} is defined differently in {[d['source'] for d in defs]}; "
                    "the inherited marking would be resolved by import order"
                ),
            })

    # -- inventory indexes -------------------------------------------------
    field_entries = {e.get("field_id"): e for e in inventory if e.get("kind") == "field"}
    bytes_by_key = {
        (e.get("revision"), e.get("offset")): e for e in inventory if e.get("kind") == "byte"
    }
    exp_page, exp_offsets = EXPANDED_BYTES[family]
    # Revisions whose whole standard file is missing (not a single byte's
    # rows, which carry an offset): every cell there is already reported.
    missing_std_revs = {
        m.get("revision") for m in mismatches
        if m.get("kind") == KIND_MISSING_STANDARD and m.get("offset") is None
    }
    # SFF-8636 comparisons refused outright (2.11 from 2.12 text, an override
    # of the declared revision): every cell there is already reported.
    refused = family == "sff-8636" and any(
        m.get("kind") in (KIND_CLAIM_211, KIND_BORROWING) for m in mismatches
    )

    # -- 1/2. per-field, per-revision cell accounting -------------------------
    compared_fields = 0
    for base_field in fields:
        if base_field.decl in reported_decl:
            continue  # its own load error is the record
        field_compared = False
        for rev in field_revisions(base_field):
            f = _field_at(base_field, rev)
            if not _applies_at(f, rev):
                continue  # excluded by the field's own since/until
            _check_interpretation_use(family, rev, f, violations)
            parts: list[str] = []
            e = field_entries.get(f.uid)
            byte2_cmis3 = family == "cmis" and rev == "3.0" and _is_lower_byte2(f)
            if e is not None and not byte2_cmis3 and rev not in byte_only_revisions:
                parts.append(((e.get("expected") or {}).get(rev) or {}).get("status") or "absent")
            if _page_ctx_of(f) == exp_page:
                for off in range(f.byte_lo, f.byte_hi + 1):
                    if off not in exp_offsets and not (byte2_cmis3 and off == 2):
                        continue
                    be = bytes_by_key.get((rev, off))
                    for bit in range(8):
                        if not (f.bit_mask >> bit) & 1:
                            continue
                        rec = next(
                            (b for b in (be or {}).get("bits") or []
                             if b.get("bit") == bit and f.uid in (b.get("covering_field_ids") or [])),
                            None,
                        )
                        if rec is not None:
                            # A bit compared against a row that carries no
                            # access authority is unresolved, not compared.
                            parts.append(
                                "unresolved" if rec.get("access_permission") is None
                                else rec.get("status") or "absent"
                            )
                        elif e is None:
                            parts.append("absent")
            if parts and all(p in _COMPARED for p in parts):
                field_compared = True
                continue
            if rev in missing_std_revs or refused:
                continue  # the revision-level error is the record for every cell
            if any(p in _COMPARED for p in parts):
                field_compared = True
            violations.append({
                "kind": KIND_UNRESOLVED_AT_REVISION,
                "field": f.name, "field_id": f.uid, "page": f.page_id,
                "offset": f.byte_lo, "revision": rev,
                "message": (
                    f"Field {f.name!r} applies at {rev} (no since/until excludes it) but its "
                    f"marking was not completely compared there ({sorted(set(parts)) or 'not in the inventory'}); "
                    "unresolved authority is never a successful conformance claim"
                ),
            })
        if field_compared:
            compared_fields += 1
    all_revisions_reported = refused or (revisions and set(revisions) <= missing_std_revs)
    if not compared_fields and not all_revisions_reported:
        # (When every revision's comparison is already refused or missing,
        # that revision-level error is the record.)
        violations.append({
            "kind": KIND_EMPTY_COMPARISON,
            "message": f"No {family} schema field was compared against an applicable standard",
        })

    # -- 4. overlapping schema markings anywhere in the map ----------------
    already = {
        (m.get("revision"), m.get("offset"), m.get("bit"))
        for m in mismatches if m.get("kind") == KIND_OVERLAPPING_FIELDS
    }
    cover: dict[tuple[str, str, int, int], list[SchemaField]] = {}
    for base_field in fields:
        for rev in field_revisions(base_field):
            f = _field_at(base_field, rev)
            if not _applies_at(f, rev):
                continue
            for off in range(f.byte_lo, f.byte_hi + 1):
                for bit in range(8):
                    if (f.bit_mask >> bit) & 1:
                        cover.setdefault((rev, _page_ctx_of(f), off, bit), []).append(f)
    for (rev, page, off, bit), fs in sorted(cover.items()):
        if len({(f.access, f.is_dynamic) for f in fs}) > 1 and (rev, off, bit) not in already:
            violations.append({
                "kind": KIND_OVERLAPPING_FIELDS, "revision": rev, "page": page,
                "offset": off, "bit": bit, "fields": [f.name for f in fs],
                "message": (
                    f"Schema fields {[f.name for f in fs]} overlap at {page} byte {off} bit "
                    f"{bit} ({rev}) with disagreeing volatility markings"
                ),
            })

    # -- 3/4/5. byte entries: authority, effects, qualification ------------
    for be in (e for e in inventory if e.get("kind") == "byte"):
        rev, off = be.get("revision"), be.get("offset")
        cands = be.get("byte_effect_candidates") or []
        if len({(c.get("effect"), c.get("scope")) for c in cands}) > 1:
            violations.append({
                "kind": KIND_CONFLICTING_AUTHORITY, "revision": rev, "offset": off,
                "message": (
                    f"Byte {off} ({rev}) constituent rows state conflicting byte-scoped "
                    f"effects {sorted({(c.get('effect'), c.get('scope')) for c in cands})}"
                ),
            })
        for b in be.get("bits") or []:
            effect = b.get("read_effect")
            auth = b.get("authority")
            if effect not in (None, "unknown") and not (
                isinstance(auth, dict) and auth.get("source_file")
            ):
                violations.append({
                    "kind": KIND_UNESTABLISHED_AUTHORITY, "revision": rev, "offset": off,
                    "bit": b.get("bit"),
                    "message": (
                        f"Byte {off} bit {b.get('bit')} ({rev}) records read effect {effect!r} "
                        "that no cited standard passage establishes"
                    ),
                })
        effect = be.get("byte_scoped_effect")
        if isinstance(effect, dict) and effect.get("effect") == "none":
            bits = be.get("bits") or []
            if len(bits) != 8 or not all(
                b.get("read_effect") == "none" and b.get("effect_established") for b in bits
            ):
                violations.append({
                    "kind": KIND_UNESTABLISHED_AUTHORITY, "revision": rev, "offset": off,
                    "message": (
                        f"Byte {off} ({rev}) records byte-scoped effect 'none' without eight "
                        "constituent bits whose 'none' read effect is established"
                    ),
                })
    for be in (e for e in inventory if e.get("kind") == "byte"):
        _qualify_byte(be, list(mismatches) + violations)

    return violations


def _finalize_comparison(
    family: str,
    schemas_dir: Path,
    fields: list[SchemaField],
    load_errors: list[dict[str, Any]],
    res: dict[str, Any],
) -> dict[str, Any]:
    """Run the completeness accounting, then set the status from it."""
    res["mismatches"].extend(account_completeness(family, schemas_dir, fields, load_errors, res))
    res["status"] = "pass" if not res["mismatches"] else "fail"
    return res


# ---------------------------------------------------------------------------
# Receipt-level validation rules (data-driven, any family/revision)
# ---------------------------------------------------------------------------


def validate_conformance_inventory(family: str, receipt: dict[str, Any]) -> list[dict[str, Any]]:
    """Validate a receipt against the D1 conformance rules.

    These rules work on receipt content, so they catch receipts that cite
    another revision's authority, claim a 2.11 comparison from 2.12-only
    input, drop required bits or hide Unknown constituents - for any family
    and any revision, not only the cases the comparators emit today.
    """
    violations: list[dict[str, Any]] = []
    inv = receipt.get("compared_inventory") or []
    revisions = list(receipt.get("revisions_checked") or [])
    standard_files = list(receipt.get("standard_files") or [])
    std_revs = {sf.get("revision") for sf in standard_files}
    std_sources = {(sf.get("revision"), sf.get("file")) for sf in standard_files}

    if not inv:
        violations.append({
            "kind": KIND_EMPTY_COMPARISON,
            "message": f"Empty comparison for family '{family}': no fields or bytes evaluated",
        })
        return violations

    # Every applicable revision must be checked with its own standard file.
    # The applicable set is derived from the family's own revision map (CMIS
    # and SFF-8472) or the receipt's schema-declared revision (SFF-8636),
    # never from the receipt's own revisions_checked, which would be
    # self-referential.
    declared = receipt.get("declared_revision")
    if family == "cmis":
        applicable = list(CMIS_REVISIONS)
    elif family == "sff-8472":
        applicable = list(SFF8472_REVISIONS)
    else:
        applicable = [declared] if declared else list(revisions)
    for rev in applicable:
        if rev not in revisions:
            violations.append({
                "kind": KIND_MISSING_STANDARD,
                "revision": rev,
                "message": f"Receipt does not record a comparison for applicable revision {rev}",
            })
        elif rev not in std_revs:
            violations.append({
                "kind": KIND_MISSING_STANDARD,
                "revision": rev,
                "message": f"Receipt records no standard file for applicable revision {rev}",
            })

    # A receipt that declares one revision while recording a comparison for
    # another launders the applicability: the declared revision must match
    # the checked one.
    if family == "sff-8636" and declared and revisions and list(revisions) != [declared]:
        violations.append({
            "kind": KIND_BORROWING,
            "revision": declared,
            "message": (
                f"Receipt declares revision {declared!r} but records a comparison for "
                f"{revisions!r}; an override is never an unrecorded replacement of the "
                "applicable standard"
            ),
        })

    # SFF-8636: never claim a 2.11 comparison from 2.12-only input.
    if family == "sff-8636" and "2.11" in revisions and "2.11" not in std_revs:
        violations.append({
            "kind": KIND_CLAIM_211,
            "revision": "2.11",
            "message": (
                "Receipt claims a 2.11 comparison without 2.11 standard authority; the cached "
                "2.12 text does not establish 2.11 applicability"
            ),
        })

    byte_only_revisions = receipt.get("byte_only_revisions") or []
    for rev in byte_only_revisions:
        if not (family == "sff-8636" and rev in (*_SFF8636_LINEAGE, "2.11", "2.12")
                and rev not in revisions):
            violations.append({"kind": KIND_BORROWING, "revision": rev, "offset": 2,
                               "message": "Revision is not eligible for this byte-only comparison"})
        if not any(e.get("kind") == "byte" and e.get("revision") == rev
                   and e.get("page") == "lower-memory" and e.get("offset") == 2 for e in inv):
            violations.append({"kind": KIND_MISSING_STANDARD, "revision": rev, "offset": 2,
                               "message": "Receipt omits the byte-only comparison"})

    def check_authority(
        rec_revision: str | None, auth: Any, where: dict[str, Any], effect: Any = None
    ) -> None:
        source_file = auth.get("source_file") if isinstance(auth, dict) else None
        if isinstance(auth, dict) and "interpretation" in auth:
            key = auth["interpretation"]
            rule = INTERPRETATIONS.get(key) if isinstance(key, str) else None
            bit = where.get("bit")
            if not (rule and rule["family"] == family and rec_revision in rule["applies"]
                    and where.get("offset") == rule["offset"] and where.get("page") == rule["page"]
                    and (bit is None or type(bit) is int and 0 <= bit < 8 and rule["mask"] & (1 << bit))
                    and source_file == STANDARD_FILENAMES.get((family, rule.get("source_revision", rec_revision)))):
                violations.append({"kind": KIND_BORROWING, "revision": rec_revision, **where,
                                   "message": f"Receipt uses {key!r} outside its interpretation authority"})
            elif (rule.get("source_revision", rec_revision), source_file) not in std_sources:
                violations.append({"kind": KIND_MISSING_STANDARD, "revision": rec_revision, **where,
                                   "message": f"Receipt omits the parsed source identity for {key}"})
            elif effect not in ("unknown", rule["effect"]):
                violations.append({"kind": KIND_UNESTABLISHED_AUTHORITY, "revision": rec_revision, **where,
                                   "message": f"Receipt effect {effect!r} does not match {key}"})
            return
        if not source_file:
            # A known effect (anything but unknown/absent) must cite a parsed
            # standard file; an unknown effect asserts nothing, so a missing
            # citation there loses no authority.
            if effect not in (None, "unknown"):
                violations.append({
                    "kind": KIND_NO_STANDARD_AUTHORITY,
                    "revision": rec_revision,
                    **where,
                    "message": (
                        f"Revision {rec_revision} record asserts effect {effect!r} "
                        "without citing a parsed standard file"
                    ),
                })
            return
        owners = FILE_TO_REVISIONS.get(str(source_file), [])
        if not owners:
            # Fail closed: an authority citing a file outside the parsed-
            # standard map (e.g. a derived or fabricated filename) belongs to
            # no revision and would bypass the borrowing rule entirely.
            violations.append({
                "kind": KIND_BORROWING,
                "revision": rec_revision,
                "source_file": source_file,
                **where,
                "message": (
                    f"Revision {rec_revision} record cites authority from {source_file}, "
                    "which is not an applicable parsed-standard file"
                ),
            })
        elif (family, rec_revision) not in owners:
            violations.append({
                "kind": KIND_BORROWING,
                "revision": rec_revision,
                "source_file": source_file,
                **where,
                "message": (
                    f"Revision {rec_revision} record cites authority from {source_file}, "
                    "which belongs to " + ", ".join(f"{f}/{r}" for f, r in owners)
                ),
            })

    for byte_entry in inv:
        if byte_entry.get("kind") != "byte":
            continue
        rev = byte_entry.get("revision")
        offset = byte_entry.get("offset")
        bits = byte_entry.get("bits") or []
        where = {"offset": offset, "page": byte_entry.get("page")}
        if rev not in revisions and not (rev in byte_only_revisions and where == {"offset": 2, "page": "lower-memory"}):
            violations.append({"kind": KIND_BORROWING, "revision": rev, **where,
                               "message": "Receipt compares a byte outside the recorded revision scope"})
        seen_bits = {b.get("bit") for b in bits if isinstance(b, dict) and "bit" in b}
        standard_mask = byte_entry.get("standard_bit_mask")
        required = (
            {b for b in range(8) if standard_mask & (1 << b)}
            if isinstance(standard_mask, int)
            else set(range(8))
        )
        missing_bits = required - seen_bits
        if missing_bits:
            violations.append({
                "kind": KIND_MISSING_RESERVED_BIT,
                "revision": rev,
                "offset": offset,
                "message": (
                    f"Byte at offset {offset} is missing bits {sorted(missing_bits)} "
                    "from the bit inventory"
                ),
            })

        for bit_rec in bits:
            if isinstance(bit_rec, dict):
                check_authority(
                    rev, bit_rec.get("authority") or {},
                    {**where, "bit": bit_rec.get("bit")},
                    bit_rec.get("read_effect"),
                )

        # Whole-byte qualification requires all eight bits of the physical
        # byte to be present and compared: a receipt claiming qualification
        # without a complete bit inventory is internally contradictory.
        if byte_entry.get("whole_byte_qualified") and len(seen_bits) != 8:
            violations.append({
                "kind": KIND_MISSING_RESERVED_BIT,
                "revision": rev,
                "offset": offset,
                "message": (
                    f"Byte at offset {offset} claims whole_byte_qualified with only "
                    f"{len(seen_bits)} of 8 constituent bits in the inventory"
                ),
            })

        # A qualification claim must be backed by its evidence (invariant 5):
        # re-derived from the recorded bits, so an edited or stale receipt
        # cannot claim it.
        if byte_entry.get("whole_byte_qualified"):
            interpretation = (byte_entry.get("byte_scoped_effect") or {}).get("authority") or {}
            key = interpretation.get("interpretation")
            rule = INTERPRETATIONS.get(key) if isinstance(key, str) else None
            requires_interpretation = (
                family == "cmis" and rev == "3.0" and where == {"offset": 2, "page": "lower-memory"}
            ) or (family == "sff-8636" and offset == 2)
            if requires_interpretation and not (
                rule and (byte_entry.get("qualification") or {}).get("readiness") == "qualified_with_inference"
                and all(b.get("inference") == rule["inference"]
                        and (b.get("authority") or {}).get("interpretation") == key for b in bits)
                and [p.get("passage") for p in interpretation.get("passages") or []] == list(rule["passages"])
            ):
                violations.append({"kind": KIND_UNJUSTIFIED_QUALIFICATION, "revision": rev, **where,
                                   "message": "Byte 2 can only qualify with its complete recorded interpretation"})
            blockers = byte_qualification_blockers(
                byte_entry,
                [m for m in receipt.get("mismatches") or [] if isinstance(m, dict)],
            )
            if blockers:
                violations.append({
                    "kind": KIND_UNJUSTIFIED_QUALIFICATION,
                    "revision": rev,
                    "offset": offset,
                    "message": (
                        f"Byte at offset {offset} claims whole_byte_qualified but "
                        + "; ".join(dict.fromkeys(blockers))
                    ),
                })

        # SFF-8472 expanded bytes carry a derived byte-scoped effect, never an
        # unmeasured literal "no effect" claim.
        if family == "sff-8472" and not byte_entry.get("byte_scoped_effect"):
            violations.append({
                "kind": KIND_OMITTED_BYTE_EFFECT,
                "revision": rev,
                "offset": offset,
                "message": (
                    f"SFF-8472 A2h byte {offset} omitted its byte-scoped effect record; "
                    "the entry must carry the standard-derived effect (unknown where the "
                    "standard leaves it implementation specific), not an unmeasured null"
                ),
            })

        effect = byte_entry.get("byte_scoped_effect") or {}
        if isinstance(effect, dict):
            check_authority(
                rev, effect.get("authority") or {}, where, effect.get("effect")
            )
            effect_name = effect.get("effect")
            if effect_name == EFFECT_ACK_STARTUP:
                required_unknown = set(byte_entry.get("unknown_constituents_required") or [])
                for bit_rec in bits:
                    if not isinstance(bit_rec, dict):
                        continue
                    b = bit_rec.get("bit")
                    if b in required_unknown and bit_rec.get("read_effect") not in ("unknown", None):
                        if bit_rec.get("schema_access") not in ("unknown", "uncovered", None):
                            violations.append({
                                "kind": KIND_HIDDEN_UNKNOWN,
                                "revision": rev,
                                "offset": offset,
                                "bit": b,
                                "message": (
                                    f"Byte {offset} acknowledges the startup interrupt while "
                                    f"hiding Unknown constituent bit {b}"
                                ),
                            })
            if family == "sff-8636" and offset == 2 and effect_name != EFFECT_ACK_STARTUP:
                violations.append({
                    "kind": KIND_OMITTED_BYTE_EFFECT,
                    "revision": rev,
                    "offset": offset,
                    "message": (
                        "SFF-8636 byte 2 omitted the AcknowledgeStartupInterrupt "
                        "byte-scoped effect"
                    ),
                })

    for field_entry in inv:
        if field_entry.get("kind") != "field":
            continue
        expected = field_entry.get("expected") or {}
        if isinstance(expected, dict):
            for rev, exp in expected.items():
                if isinstance(exp, dict):
                    check_authority(
                        rev, exp.get("authority"),
                        {"field": field_entry.get("field_name")},
                    )
        if field_entry.get("status") in ("no_authority", "marking_error"):
            violations.append({
                "kind": (
                    KIND_NO_STANDARD_AUTHORITY if field_entry.get("status") == "no_authority"
                    else KIND_SKIPPED_FIELD
                ),
                "field": field_entry.get("field_name"),
                "message": (
                    f"Field entry for {field_entry.get('field_name')!r} has status "
                    f"{field_entry.get('status')!r}; a marked field is never silently skipped"
                ),
            })

    return violations
