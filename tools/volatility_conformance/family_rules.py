"""Per-family volatility conformance rules (CMIS, SFF-8636, SFF-8472)."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any

from .accounting import _finalize_comparison
from .compare_common import (
    _applies_at,
    _compare_all_covering,
    _compare_field_entry,
    _covering_fields,
    _dedupe_rows,
    _interpreted_byte2_entry,
    _is_lower_byte2,
    _match_rows,
    _page_ctx_of,
    _record_marking_errors,
    _select_bit_row,
    _sff8636_byte_only_revisions,
)
from .constants import (
    CMIS_EXPANDED_BYTES,
    CMIS_REVISIONS,
    CONVENTION_PASSAGES,
    EFFECT_ACK_STARTUP,
    EFFECT_ALARM_LATCH,
    EFFECT_CLEAR_ON_READ,
    KIND_BORROWING,
    KIND_CLAIM_211,
    KIND_EMPTY_COMPARISON,
    KIND_HIDDEN_UNKNOWN,
    KIND_MISSING_RESERVED_BIT,
    KIND_MISSING_STANDARD,
    KIND_MIXED_ACCESS,
    KIND_NO_STANDARD_AUTHORITY,
    KIND_OMITTED_BYTE_EFFECT,
    SFF8472_EXPANDED_BYTES,
    SFF8472_REVISIONS,
    SFF8636_EXPANDED_BYTES,
    STANDARD_FILENAMES,
    _SFF8636_LINEAGE,
    InputError,
    norm_text,
    passage_norm,
)
from .schema_ir import SchemaField, family_declared_revision, load_family_fields
from .std_parser import (
    ParsedStandard,
    StdRow,
    _convention_citation,
    _std_for_revision,
    parse_cmis_type,
    parse_standard_file,
)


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
        # authority; never borrow 4.0-5.4 authority for 3.0.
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
        if rev == "5.4" and row.page_ctx == "00h" and row.byte_lo == row.byte_hi == 221:
            # The checksum clause assigns read-only permission to its input,
            # including 221, despite the custom contents. The following
            # custom area is outside that scope. Neither gets a read-effect
            # guarantee from the checksum clause.
            key = "administrative_checksum_5.4"
            cit, err = _convention_citation("cmis", key, std, report, mismatches, rev)
            if err is None and cit is not None and passage_norm(
                "from byte 128 to byte 221, inclusive"
            ) in std.norm_lines[cit["source_line"] - 1]:
                authority = cit
                access = "ro"
    elif access is not None:
        if rev in CONVENTION_PASSAGES[("cmis", "read_side_effect")]["applies"]:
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


def compare_sff8636(
    schemas_dir: Path,
    standards_dir: Path | None,
    authority_report: dict[str, Any] | None,
    specific_revision: str | None = None,
    fields: list[SchemaField] | None = None,
    load_errors: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Compare SFF-8636 schema markings against the declared revision."""
    schema_declared = family_declared_revision("sff-8636", schemas_dir)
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
        access = "unknown"
        if row.page_ctx == "03h" and rev == "12.5a":
            # Section 13 gives the host a page-wide read-only permission.
            # It separates manufacturer writes and says nothing about read
            # effects. Do not infer passive access from either this or the name.
            cit, err = _convention_citation(
                "sff-8472", "host_read_only_calibration_page", std, report, mismatches, rev,
            )
            if err is None and cit is not None:
                access = "ro"
                authority = cit
        return {
            "access": access, "read_effect": "unknown", "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
        }
    if (rev == "12.5a" and row.page_ctx == "02h"
            and row.byte_lo == row.byte_hi in (174, 175)
            and row.bit_lo is not None and row.bit_lo == row.bit_hi
            and re.match(r"Table 12-6\b", row.table_title or "")):
        # The table identifies the actual bits; the §12.3.2 passage, not
        # the spelling of the schema field or its access, gives them CoR.
        cit, err = _convention_citation("sff-8472", "rpm_latched_alarms", std, report, mismatches, rev)
        if err is None and cit is not None:
            return {
                "access": "ro_cor", "read_effect": EFFECT_CLEAR_ON_READ, "inference": None,
                "authority": cit, "standard_type": row.type_text or None,
            }
        return {
            "access": None, "read_effect": None, "inference": None,
            "authority": authority, "standard_type": row.type_text or None,
            "reason": "§12.3.2 RPM alarm passage not found",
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
            if row.page_ctx == "a2h" and row.byte_lo == row.byte_hi == 110:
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
    if row.page_ctx == "a2h" and row.byte_lo in (112, 113, 116, 117):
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
    if row.page_ctx == "a2h" and row.byte_lo == row.byte_hi == 110 and row.bit_lo is not None:
        # A byte-level map entry names the status/control register, but does
        # not say that every constituent bit is a read-only state bit.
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
        if f.byte_lo <= offset <= f.byte_hi and f.bit_lo is None and _applies_at(f, rev)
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
    """Compare SFF-8472 markings against each applicable primary edition."""
    revisions = list(SFF8472_REVISIONS)
    if fields is None:
        fields, load_errors = load_family_fields("sff-8472", schemas_dir)
    load_errors = list(load_errors or [])

    standard_files: list[dict[str, str]] = []
    mismatches: list[dict[str, Any]] = list(load_errors)
    stds = {
        rev: _std_for_revision("sff-8472", rev, standards_dir, standard_files, mismatches)
        for rev in revisions
    }

    inventory: list[dict[str, Any]] = []
    expanded_fields = [
        f for f in fields
        if _page_ctx_of(f) == "a2h"
        and any(f.byte_lo <= b <= f.byte_hi for b in SFF8472_EXPANDED_BYTES)
    ]
    marking_ok = {id(f): not _record_marking_errors(f, mismatches) for f in fields}

    for rev, std in stds.items():
        if std is None:
            continue  # _std_for_revision recorded why this edition was not compared
        for offset in SFF8472_EXPANDED_BYTES:
            entry = _sff8472_expanded_byte_entry(
                std, rev, authority_report, offset, expanded_fields, mismatches
            )
            if entry is not None:
                inventory.append(entry)

    # Include field entries even for bit-expanded locations: those entries
    # carry marking and applicability evidence; byte entries carry readiness.
    if standard_files:
        for field in fields:
            inventory.append(_compare_field_entry(
                field, "sff-8472", revisions, stds, authority_report,
                _sff8472_row_expectation, mismatches, marking_ok[id(field)],
            ))

    if not inventory:
        mismatches.append({
            "kind": KIND_EMPTY_COMPARISON,
            "message": "No SFF-8472 fields or bytes were compared",
        })

    return _finalize_comparison("sff-8472", schemas_dir, fields, load_errors, {
        "family": "sff-8472",
        "revisions_checked": revisions,
        "declared_revision": "12.5a",
        "standard_files": standard_files,
        "compared_inventory": inventory,
        "mismatches": mismatches,
    })
