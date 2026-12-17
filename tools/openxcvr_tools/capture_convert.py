"""Shared EEPROM capture parsing, per-page `.bin` slice I/O, and provenance rendering.

Used by `tools/optoe-to-bin.py`, `tools/oom-to-bin.py`, and `tools/fboss-to-bin.py`.
"""

from __future__ import annotations

from pathlib import Path
import re
import sys
from typing import Iterable, Mapping, TextIO

# SFF-8024 identifier byte -> OpenXCVR spec family.
IDENTIFIER_TO_SPEC: dict[int, str] = {
    0x03: "sff-8472",   # SFP / SFP+ / SFP28
    0x0B: "sff-8472",   # Module + cable
    0x0C: "sff-8636",   # QSFP (legacy)
    0x0D: "sff-8636",   # QSFP+
    0x11: "sff-8636",   # QSFP28
    0x18: "cmis",       # QSFP-DD double density
    0x19: "cmis",       # OSFP
    0x1B: "cmis",       # DSFP
    0x1E: "cmis",       # QSFP112
    0x1F: "cmis",       # QSFP-DD CMIS r5+
}

# SFF-8024 identifier byte -> human-readable form-factor label.
IDENTIFIER_LABELS: dict[int, str] = {
    0x03: "SFP / SFP+ / SFP28",
    0x0B: "Module + cable",
    0x0C: "QSFP (legacy)",
    0x0D: "QSFP+",
    0x11: "QSFP28",
    0x18: "QSFP-DD",
    0x19: "OSFP",
    0x1B: "DSFP",
    0x1E: "QSFP112",
    0x1F: "QSFP-DD (CMIS r5+)",
}

HEX_PAIR_RE = re.compile(r"[0-9A-Fa-f]{2}")


def format_cmis_revision(rev_byte: int) -> str:
    """Format CMIS Lower:1 revision byte as '<major>.<minor>'."""
    return f"{(rev_byte >> 4) & 0xF}.{rev_byte & 0xF}"


def detect_spec(lower_bytes: bytes, *, error_cls: type[Exception] = ValueError) -> str:
    """Detect spec family ('sff-8472', 'sff-8636', or 'cmis') from Lower:0 identifier."""
    if not lower_bytes:
        raise error_cls("empty lower memory — cannot detect spec family")
    ident = lower_bytes[0]
    spec = IDENTIFIER_TO_SPEC.get(ident)
    if spec is None:
        raise error_cls(f"unknown identifier byte 0x{ident:02x} — cannot detect spec family")
    return spec


def parse_hex_tokens(
    payload: str,
    *,
    allow_words: bool = False,
    strict: bool = False,
    context: str = "",
) -> bytes:
    """Parse whitespace-delimited hex bytes (and optional multi-byte words) into bytes."""
    out = bytearray()
    for token in payload.split():
        if allow_words:
            if len(token) % 2:
                suffix = f" in line {context!r}" if context else ""
                raise ValueError(f"odd-length hex token {token!r}{suffix}")
            for pair in HEX_PAIR_RE.findall(token):
                out.append(int(pair, 16))
        else:
            if len(token) != 2:
                if strict:
                    raise ValueError(f"expected 2-char hex byte, got {token!r}")
                continue
            try:
                out.append(int(token, 16))
            except ValueError:
                if strict:
                    raise
                continue
    return bytes(out)


def parse_offset_hex_lines(
    text: str,
    line_re: re.Pattern[str],
    *,
    group_index: int = 1,
) -> bytes:
    """Extract hex byte payloads from lines matching an offset-prefixed dump regex."""
    out = bytearray()
    for line in text.splitlines():
        m = line_re.match(line)
        if not m:
            continue
        out.extend(parse_hex_tokens(m.group(group_index)))
    return bytes(out)


def page_bin_path(stem: Path, tag: str) -> Path:
    """Build canonical `<stem>.<tag>.bin` output path."""
    return stem.with_suffix(f".{tag}.bin")


def upper_page_tag(page_id: int) -> str:
    """Build canonical upper page filename tag `page-NNh`."""
    return f"page-{page_id:02x}h"


def write_bin_slice(stem: Path, tag: str, data: bytes) -> Path:
    """Write one binary slice to `<stem>.<tag>.bin` and return its Path."""
    out = page_bin_path(stem, tag)
    out.write_bytes(data)
    return out


def write_paged_slices(
    stem: Path,
    *,
    lower: bytes | None = None,
    upper_pages: Mapping[int, bytes] | None = None,
) -> list[Path]:
    """Write `<stem>.lower.bin` (if supplied) and sorted `<stem>.page-NNh.bin` slices."""
    written: list[Path] = []
    if lower is not None:
        written.append(write_bin_slice(stem, "lower", lower))
    if upper_pages:
        for page_id in sorted(upper_pages):
            written.append(write_bin_slice(stem, upper_page_tag(page_id), upper_pages[page_id]))
    return written


def report_written(paths: Iterable[Path], *, stream: TextIO | None = None) -> None:
    """Print canonical `wrote <path> (<N> bytes)` lines for each emitted `.bin` file."""
    out_stream = sys.stdout if stream is None else stream
    for path in paths:
        print(f"wrote {path} ({path.stat().st_size} bytes)", file=out_stream)


def decode_ascii_field(data: bytes, start: int, end: int) -> str:
    """Decode an ASCII field that may be NUL- or space-padded."""
    if end > len(data):
        return "(short read)"
    raw = data[start:end]
    return raw.replace(b"\x00", b"").decode("ascii", errors="replace").strip()


def decode_oui(data: bytes, start: int) -> str:
    """Decode a 3-byte IEEE OUI at `data[start:start+3]` as `XX:XX:XX`."""
    if start + 3 > len(data):
        return "??:??:??"
    return ":".join(f"{b:02X}" for b in data[start : start + 3])


def render_provenance_md(
    stem: Path,
    spec: str,
    lower_bytes: bytes,
    page0_or_a0h: bytes,
    *,
    captured_from: dict[str, str | None],
    notes: str | None,
    tool_name: str = "tools/optoe-to-bin.py",
) -> str:
    """Generate a draft `.md` provenance template for a captured transceiver EEPROM."""
    ident = lower_bytes[0] if lower_bytes else 0
    ident_label = IDENTIFIER_LABELS.get(ident, f"unknown(0x{ident:02x})")

    # Per-spec identity field offsets — SFF-8472, SFF-8636, and CMIS each have
    # a different Page 00h / A0h layout.
    if spec == "sff-8472":
        vendor = decode_ascii_field(page0_or_a0h, 20, 36)
        oui = decode_oui(page0_or_a0h, 37)
        pn = decode_ascii_field(page0_or_a0h, 40, 56)
        rev = decode_ascii_field(page0_or_a0h, 56, 60)
        sn = decode_ascii_field(page0_or_a0h, 68, 84)
        date = decode_ascii_field(page0_or_a0h, 84, 92)
        compliance_rev = page0_or_a0h[94] if len(page0_or_a0h) > 94 else 0
        rev_byte = f"compliance byte 94 = 0x{compliance_rev:02x}"
        identity_rows = [
            ("Vendor name", vendor, "A0h:20-35"),
            ("Vendor OUI", oui, "A0h:37-39"),
            ("Vendor PN", pn, "A0h:40-55"),
            ("Vendor revision", rev, "A0h:56-59"),
            ("Vendor S/N", sn, "A0h:68-83"),
            ("Date code", date, "A0h:84-91"),
        ]
        redaction_targets = (
            "vendor S/N at A0h:68-83 + date code at A0h:84-91, then recompute "
            "CC_EXT at A0h:95 (low-order 8 bits of sum of A0h:64-94, per "
            "SFF-8472 v12.5a § 8.12)"
        )
    elif spec == "sff-8636":
        rev_byte = (
            f"Lower:1 = 0x{lower_bytes[1]:02x} (compliance byte; see Table 6-3)"
        ) if len(lower_bytes) > 1 else "n/a"
        vendor = decode_ascii_field(page0_or_a0h, 20, 36)
        oui = decode_oui(page0_or_a0h, 37)
        pn = decode_ascii_field(page0_or_a0h, 40, 56)
        rev = decode_ascii_field(page0_or_a0h, 56, 58)
        sn = decode_ascii_field(page0_or_a0h, 68, 84)
        date = decode_ascii_field(page0_or_a0h, 84, 92)
        identity_rows = [
            ("Vendor name", vendor, "Page 00h:20-35"),
            ("Vendor OUI", oui, "Page 00h:37-39"),
            ("Vendor PN", pn, "Page 00h:40-55"),
            ("Vendor revision", rev, "Page 00h:56-57"),
            ("Vendor S/N", sn, "Page 00h:68-83"),
            ("Date code", date, "Page 00h:84-91"),
        ]
        redaction_targets = (
            "vendor S/N at Page 00h:68-83 + date code at Page 00h:84-91, then "
            "recompute CC_EXT at Page 00h:95 (low-order 8 bits of sum of "
            "Page 00h:64-94, per SFF-8636 v2.11 § 6.3.29)"
        )
    else:
        rev_byte = (
            f"Lower:1 = 0x{lower_bytes[1]:02x} ({format_cmis_revision(lower_bytes[1])})"
        ) if len(lower_bytes) > 1 else "n/a"
        vendor = decode_ascii_field(page0_or_a0h, 1, 17)
        oui = decode_oui(page0_or_a0h, 17)
        pn = decode_ascii_field(page0_or_a0h, 20, 36)
        rev = decode_ascii_field(page0_or_a0h, 36, 38)
        sn = decode_ascii_field(page0_or_a0h, 38, 54)
        date = decode_ascii_field(page0_or_a0h, 54, 62)
        identity_rows = [
            ("Vendor name", vendor, "Page 00h:1-16"),
            ("Vendor OUI", oui, "Page 00h:17-19"),
            ("Vendor PN", pn, "Page 00h:20-35"),
            ("Vendor revision", rev, "Page 00h:36-37"),
            ("Vendor S/N", sn, "Page 00h:38-53"),
            ("Date code", date, "Page 00h:54-61"),
        ]
        redaction_targets = (
            "vendor S/N at Page 00h:38-53 + date code at Page 00h:54-61 "
            "(CMIS does not checksum identity bytes, so no recomputation needed)"
        )

    captured_from_str = (
        ", ".join(f"{k}={v}" for k, v in captured_from.items() if v)
        or "(unspecified — fill in)"
    )
    notes_str = (
        notes
        or "(fill in — what makes this fixture interesting? notable schema "
        "interactions exercised? edge cases?)"
    )
    identity_table = "\n".join(
        f"| {label} | `{value or '(empty)'}` | {source} |"
        for label, value, source in identity_rows
    )

    return f"""\
# {stem.name}

> **DRAFT — REVIEW BEFORE SUBMITTING UPSTREAM.** This file is auto-generated
> by `{tool_name}`. Verify license compatibility, edit anonymization
> section if vendor S/N or date code could identify the source deployment, and
> add the per-fixture notes that motivate the submission.

## Module identification

| Field | Value | Source |
|------|-------|--------|
| Identifier (Lower:0) | `0x{ident:02x}` ({ident_label}) | SFF-8024 Table 4-1 |
| Spec family | `{spec}` | byte-0 detection |
| Revision | {rev_byte} | byte 1 |
{identity_table}

## Pages included

See sibling `.bin` files in the same directory.

## Source

- **Captured by**: `{tool_name}`
- **Captured from**: {captured_from_str}
- **Capture date**: (fill in capture date)
- **Switch / host**: (fill in switch model + SONiC version, or other Linux host details)
- **Firmware revision**: (fill in module firmware revision if known — useful for cross-fixture comparisons)

## License

- **Submitter's right to redistribute**: (fill in — vendor permission, retired hardware, test-bench module never in production, etc.)
- **Proposed license**: (Apache-2.0 / MIT / CC0 / public domain — match what the openxcvr project accepts per `tests/fixtures/README.md`)

## Anonymization

Vendor S/N and date code can identify a specific deployment. Decide whether to:

- **Preserve verbatim** (typical for retired hardware or vendor-supplied test modules).
- **Redact**: zero out {redaction_targets}.

Note any redaction here: (fill in — what was redacted and why)

## Notes

{notes_str}
"""
