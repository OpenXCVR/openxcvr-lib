"""Completeness accounting and receipt-level conformance inventory validation."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from .constants import (
    CMIS_REVISIONS,
    EFFECT_ACK_STARTUP,
    EXPANDED_BYTES,
    FILE_TO_REVISIONS,
    INTERPRETATIONS,
    KIND_BORROWING,
    KIND_CLAIM_211,
    KIND_CONFLICTING_AUTHORITY,
    KIND_EMPTY_COMPARISON,
    KIND_HIDDEN_UNKNOWN,
    KIND_MISSING_RESERVED_BIT,
    KIND_MISSING_STANDARD,
    KIND_NO_STANDARD_AUTHORITY,
    KIND_OMITTED_BYTE_EFFECT,
    KIND_OVERLAPPING_FIELDS,
    KIND_SKIPPED_FIELD,
    KIND_UNACCOUNTED_INPUT,
    KIND_UNESTABLISHED_AUTHORITY,
    KIND_UNJUSTIFIED_QUALIFICATION,
    KIND_UNRESOLVED_AT_REVISION,
    SFF8472_REVISIONS,
    STANDARD_FILENAMES,
    _SFF8636_LINEAGE,
)
from .compare_common import (
    _applies_at,
    _byte2_changes_supported,
    _check_interpretation_use,
    _field_at,
    _is_lower_byte2,
    _page_ctx_of,
    _sff8636_byte_only_revisions,
    _sff8472_calibration_mode,
)
from .schema_ir import SchemaField, schema_declarations, template_definitions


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
    # Revisions whose whole standard file is missing or refused (not a
    # single byte's rows): the input-level error already accounts for every cell.
    missing_std_revs = {
        m.get("revision") for m in mismatches
        if (m.get("kind") == KIND_MISSING_STANDARD and m.get("offset") is None)
        or (m.get("kind") == KIND_BORROWING and m.get("file"))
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
        # The SFF-8472 calibration selector is a binary hardware bit. Check
        # for conflicts in each branch, including unconditional fields in
        # both. Never assume unrelated schema predicates are exclusive.
        active_sets = (fs,)
        if family == "sff-8472" and page == "a2h" and 56 <= off <= 94:
            active_sets = tuple([f for f in fs if _sff8472_calibration_mode(f) in (None, mode)]
                                for mode in (0, 1))
        conflict = next((active for active in active_sets
                         if len({(f.access, f.is_dynamic) for f in active}) > 1), None)
        if conflict and (rev, off, bit) not in already:
            names = [f.name for f in conflict]
            violations.append({
                "kind": KIND_OVERLAPPING_FIELDS, "revision": rev, "page": page,
                "offset": off, "bit": bit, "fields": names,
                "message": (
                    f"Schema fields {names} overlap at {page} byte {off} bit "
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

    for source in standard_files:
        rev = source.get("revision")
        expected = STANDARD_FILENAMES.get((family, rev))
        if expected is None or source.get("file") != expected:
            violations.append({
                "kind": KIND_BORROWING,
                "revision": rev,
                "message": (
                    f"Receipt records {source.get('file')!r} as the standard file for "
                    f"{family} {rev}; expected {expected!r}"
                ),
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
