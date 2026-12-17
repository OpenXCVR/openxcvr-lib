"""Canonical D1 volatility conformance vocabulary, mappings, and text helpers."""

from __future__ import annotations

import hashlib
import re
from pathlib import Path
from typing import Any

# ---------------------------------------------------------------------------
# Canonical D1 vocabulary
# ---------------------------------------------------------------------------

ALLOWED_ACCESS = frozenset({"ro", "rw", "rww", "wo", "wo_sc", "ro_cor", "unknown"})
# Access spellings retired by the D1 migration.
RETIRED_ACCESS_SPELLINGS = frozenset({"cor", "rw_with_state_guard"})
# behavior.latching leaves the vocabulary; its values are retired spellings.
RETIRED_LATCHING_SPELLINGS = frozenset(
    {"clear_on_read", "clear_on_read_when_condition_clears", "implementation_defined"}
)

SUPPORTED_FAMILIES = ("cmis", "sff-8636", "sff-8472")

CMIS_REVISIONS = ("3.0", "4.0", "5.0", "5.1", "5.2", "5.3", "5.4")
SFF8472_REVISIONS = ("12.3", "12.4", "12.5a")

# The applicable parsed standard file per (family, revision). This table is
# the applicability map: a receipt may only cite the file of its own revision,
# and a missing applicable file is an error, never a silent skip.
STANDARD_FILENAMES = {
    ("cmis", "3.0"): "cmis__CMIS3p0_Third_Party_Spec.md",
    ("cmis", "4.0"): "cmis__CMIS4p0_Third_Party_Spec.md",
    ("cmis", "5.0"): "cmis__CMIS5p0_Third_Party_Spec.md",
    ("cmis", "5.1"): "cmis__CMIS5p1_Third_Party_Spec.md",
    ("cmis", "5.2"): "cmis__OIF-CMIS-05.2.md",
    ("cmis", "5.3"): "cmis__OIF-CMIS-05.3.md",
    ("cmis", "5.4"): "cmis__OIF-CMIS-05.4.md",
    ("sff-8636", "2.11"): "sff-8636__SFF-8636-Rev2.11.md",
    ("sff-8636", "2.12"): "sff-8636__SFF-8636-Rev2.12.md",
    ("sff-8472", "12.3"): "sff-8472__SFF-8472-Rev12.3.md",
    ("sff-8472", "12.4"): "sff-8472__SFF-8472-Rev12.4.md",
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
KIND_UNPARSEABLE_ROW = "unparseable_standard_row"
KIND_CONFLICTING_ROWS = "conflicting_standard_rows"
KIND_OVERLAPPING_FIELDS = "overlapping_fields_disagree"
KIND_UNACCOUNTED_INPUT = "unaccounted_schema_input"
KIND_UNRESOLVED_AT_REVISION = "unresolved_at_applicable_revision"
KIND_UNESTABLISHED_AUTHORITY = "unestablished_authority"
KIND_CONFLICTING_AUTHORITY = "conflicting_authority"
KIND_UNJUSTIFIED_QUALIFICATION = "unjustified_whole_byte_qualification"

# The only interpretation exceptions for these bytes. A lineage source is
# evidence for the stated inference, not the applicable text of an older rev.
_SFF8636_LINEAGE = ("1.3", "1.4", "1.5", "2.0", "2.5", "2.8")
_STARTUP_READ = (
    "The IntL bit will remain asserted until a read is performed of the "
    "Data_Not_Ready bit (Byte 2)."
)
_SFF8636_STATUS_ROWS = (
    (0xF0, "Reserved"),
    (0x08, "Reserved"),
    (0x04, "Flat_mem"),
    (0x02, "IntL"),
    (0x01, "Data_Not_Ready"),
)
INTERPRETATIONS: dict[str, dict[str, Any]] = {
    "cmis3_management_byte2": {
        "family": "cmis",
        "applies": ("3.0",),
        "page": "lower-memory",
        "offset": 2,
        "mask": 0xFF,
        "effect": "none",
        "table": "Table 18- Identifier and Status Summary (Lower Page)",
        "rows": (
            (0x80, "Flat_mem"),
            (0x40, "CLEI present"),
            (0x30, "Reserved"),
            (0x0C, "TWI Maximum speed"),
            (0x03, "Reserved"),
        ),
        "passages": (
            "This portion of the address space is always directly addressable",
            "The ID and Status fields described in Table 18 provide fundamental memory map characteristics",
        ),
        "inference": (
            "CMIS 3.0 Table 18 assigns no read-triggered function to any constituent "
            "of lower byte 2; reading it changes no module state."
        ),
    },
    "sff8636_startup_byte2": {
        "family": "sff-8636",
        "applies": ("2.11", "2.12"),
        "page": "lower-memory",
        "offset": 2,
        "mask": 0xFF,
        "effect": EFFECT_ACK_STARTUP,
        "table": "Table 6-3 Status Indicators (Page 00h Bytes 1-2)",
        "rows": _SFF8636_STATUS_ROWS,
        "passages": (_STARTUP_READ,),
        "inference": (
            "SFF-8636 lower byte 2 has no read effect beyond acknowledging startup "
            "IntL; reserved bits add no effect and other pending interrupts are not "
            "cleared by this acknowledgment."
        ),
    },
    "sff8636_startup_byte2_lineage": {
        "family": "sff-8636",
        "applies": _SFF8636_LINEAGE,
        "page": "lower-memory",
        "offset": 2,
        "mask": 0xFF,
        "source_revision": "2.12",
        "effect": EFFECT_ACK_STARTUP,
        "table": "Table 6-3 Status Indicators (Page 00h Bytes 1-2)",
        "rows": _SFF8636_STATUS_ROWS,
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
        "inference": (
            "Rev 2.12 change history supports the same single startup acknowledgment "
            "on lower byte 2, not historical bit meanings or a direct comparison of "
            "the cited older revision."
        ),
    },
}

CMIS_EXPANDED_BYTES = (3, 8, 9, 10, 11, 12, 13)
SFF8636_EXPANDED_BYTES = tuple([2] + list(range(3, 22)))
SFF8472_EXPANDED_BYTES = (110, 111, 112, 113, 116, 117)

EXPANDED_BYTES = {
    "cmis": ("lower", CMIS_EXPANDED_BYTES),
    "sff-8636": ("lower", SFF8636_EXPANDED_BYTES),
    "sff-8472": ("a2h", SFF8472_EXPANDED_BYTES),
}

# Distinctive fragments of the researched passages this tool relies on.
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
        "applies": ("5.0", "5.1", "5.2", "5.3", "5.4"),
        "meaning": "reserved locations accessible and zero-initialized with no other module obligations",
    },
    ("cmis", "read_side_effect"): {
        "fragment": "Side effects of a READ",
        "applies": ("5.0", "5.1", "5.2", "5.3", "5.4"),
        "meaning": "read side effects must be specified to exist; COR is byte-scoped",
    },
    ("cmis", "administrative_checksum_5.4"): {
        "fragment": "read-only static data on Page 00h",
        "applies": ("5.4",),
        "meaning": "§8.3.11 defines RO checksum input through byte 221; not a read-effect statement",
    },
    ("cmis", "access_types"): {
        "fragment": "A read-only element with clear-on-read (clear-after-read) side effect",
        "applies": ("5.0", "5.1", "5.2", "5.3", "5.4"),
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
    ("sff-8472", "host_read_only_calibration_page"): {
        "fragment": "page 03h is read-only by the host application",
        "applies": ("12.5a",),
        "meaning": "§13 restricts host writes; this does not establish a read effect",
    },
    ("sff-8472", "enhanced_options"): {
        "fragment": "remain readable and writable",
        "applies": SFF8472_REVISIONS,
        "meaning": "byte 110 bits 3 and 6 are host controls (RW); all bits readable",
    },
    ("sff-8472", "rpm_latched_alarms"): {
        "fragment": "Cleared On Read (COR) only if the alarm condition no longer prevails after the read operation",
        "applies": ("12.5a",),
        "meaning": "§12.3.2 restricts real Table 12-6 alarms to conditional clear-on-read",
    },
    ("sff-8472", "latched_flags"): {
        "fragment": "may be latched or nonlatched",
        "edition_fragments": dict.fromkeys(("12.3", "12.4"), "may be latched or non-latched"),
        "applies": SFF8472_REVISIONS,
        "meaning": "bytes 112-117 flag latching is implementation specific; read effect stays unknown",
    },
}


class InputError(Exception):
    """An input reference failed to resolve (missing file, unparseable YAML)."""


# ---------------------------------------------------------------------------
# Text & hash helpers
# ---------------------------------------------------------------------------

_MD_ESCAPE_RE = re.compile(r"\\([_#*<>|\[\]()`])")
_WS_RE = re.compile(r"\s+")
_SPACE_BEFORE_PUNCT_RE = re.compile(r"\s+([,.;:)])")


def norm_text(s: str | None) -> str:
    """Normalize markdown text for comparison (unescape, collapse space)."""
    if not s:
        return ""
    s = _MD_ESCAPE_RE.sub(r"\1", s)
    return _WS_RE.sub(" ", s).strip()


def passage_norm(s: str | None) -> str:
    """Normalize text for passage search (collapses stray spaces before punctuation)."""
    return _SPACE_BEFORE_PUNCT_RE.sub(r"\1", norm_text(s))


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()
