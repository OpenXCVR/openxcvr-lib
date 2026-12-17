"""Shared marking comparison, revision-window resolution, and byte-2 interpretation helpers."""

from __future__ import annotations

from copy import copy
import re
from typing import Any

from .constants import (
    ALLOWED_ACCESS,
    EFFECT_CLEAR_ON_READ,
    INTERPRETATIONS,
    KIND_ACCESS_MISMATCH,
    KIND_BORROWING,
    KIND_CONFLICTING_ROWS,
    KIND_HIDDEN_UNKNOWN,
    KIND_MISSING_MARKING,
    KIND_MISSING_RESERVED_BIT,
    KIND_NO_STANDARD_AUTHORITY,
    KIND_OVERLAPPING_FIELDS,
    KIND_PASSAGE_NOT_FOUND,
    KIND_RETIRED_MARKING,
    KIND_UNESTABLISHED_AUTHORITY,
    KIND_UNPARSEABLE_MARKING,
    STANDARD_FILENAMES,
    _SFF8636_LINEAGE,
    norm_text,
)
from .schema_ir import SchemaField
from .std_parser import ParsedStandard, StdRow, _page_value, parse_cmis_type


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
    expected_access: str | None, expected_effect: str | None, inference: str | None,
    field: SchemaField,
) -> list[str]:
    """The schema access spellings that conform at a location.

    - a typed location accepts its own type (plus ro_cor where the standard
      establishes clear-on-read);
    - an honestly Unknown marking conforms wherever the standard leaves the
      read effect undefined or the effect rests on interpretation;
    - a reserved location with only interpretive authority (CMIS 4.0-5.4)
      accepts both the interpretation (ro) and the conservative unknown.
    """
    if expected_access is None:
        return ["unknown"]
    allowed = {expected_access}
    # The schema can express these CMIS types on orthogonal write/change
    # axes. Neither form makes an otherwise unknown read effect passive.
    if expected_access == "wo_sc" and field.write_trigger == "self_clearing":
        allowed.add("wo")
    if expected_access == "rww" and field.is_dynamic is True:
        allowed.add("rw")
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
    # Only schema applicability uses the runtime compliance label; receipt
    # keys, filenames and citations always use the printed document edition.
    rk = _rev_key("12.5" if rev == "12.5a" else rev)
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
    if field.is_dynamic is None and field.marking_source != "reserved_instance":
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
    field: SchemaField,
    expected: dict[str, Any],
    where: dict[str, Any],
    mismatches: list[dict[str, Any]],
) -> bool:
    """Compare one marking against one expected location; True on mismatch."""
    schema_access = field.access
    if schema_access is None or schema_access not in ALLOWED_ACCESS:
        # The field-level marking error is recorded by _record_marking_errors;
        # this bit cannot conform.
        return True
    allowed = _allowed_schema_access(
        expected.get("access"), expected.get("read_effect"), expected.get("inference"), field,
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
        if _compare_bits_against_expected(f, expected, where, mismatches):
            bit_status = "mismatch"
    return bit_status


def _sff8472_calibration_mode(field: SchemaField) -> int | None:
    """Recognize only the A0h:92.4 discriminator named by §§ 9.5–9.6."""
    if _page_ctx_of(field) != "a2h" or not 56 <= field.byte_lo <= field.byte_hi <= 94:
        return None
    if not isinstance(field.present_when, str):
        return None
    m = re.fullmatch(r"page_a0h_base_memory\.externally_calibrated\s*==\s*([01])",
                     field.present_when.strip())
    return int(m[1]) if m else None


def _cmis_shadowed_overview(row: StdRow, rows: list[StdRow], field: SchemaField) -> bool:
    """A typed detail can narrow an untyped overview, not contradict a peer detail."""
    if (not row.is_reserved_name() or row.bit_lo is not None
            or parse_cmis_type(row.type_text)["access"] is not None
            or not re.search(r"\bOverview\b", row.table_title or "", re.I)):
        return False
    detail = [r for r in rows if r.table_title and r.table_title != row.table_title
              and not re.search(r"\bOverview\b", r.table_title, re.I)
              and parse_cmis_type(r.type_text)["access"] is not None]
    wanted = row.bit_mask & field.bit_mask
    for byte in range(max(row.byte_lo, field.byte_lo), min(row.byte_hi, field.byte_hi) + 1):
        mask = 0
        for r in detail:
            if r.byte_lo <= byte <= r.byte_hi:
                mask |= r.bit_mask
        if wanted & ~mask:
            return False  # the overview is still needed to account for some bits
    return True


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
        if family == "sff-8472":
            mode = _sff8472_calibration_mode(field)
            if mode is not None:
                rows = [r for r in rows if r.calibration_mode in (None, mode)]
        elif family == "cmis":
            rows = [r for r in rows if not _cmis_shadowed_overview(r, rows, field)]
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
            if _compare_bits_against_expected(field, expected, where, mismatches):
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
                        expected.get("inference"), field,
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


def _sff8636_byte_only_revisions(fields: list[SchemaField], declared_rev: str) -> list[str]:
    supported = (*_SFF8636_LINEAGE, "2.11", "2.12")
    if declared_rev in ("2.11", "2.12") and any(
        _is_lower_byte2(f) and _interpretation_provenance(_field_at(f, rev)) is not None
        for f in fields for rev in supported if _applies_at(f, rev)
    ):
        return [rev for rev in supported if rev != declared_rev]
    return []
