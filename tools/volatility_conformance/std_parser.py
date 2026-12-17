"""Parsed-standard markdown table ingestion, convention citations, and authority reports."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

from .constants import (
    AUTHORITY_REPORT_FILES,
    CONVENTION_PASSAGES,
    KIND_BORROWING,
    KIND_CONFLICTING_ROWS,
    KIND_MISSING_STANDARD,
    KIND_PASSAGE_NOT_FOUND,
    KIND_UNPARSEABLE_ROW,
    STANDARD_FILENAMES,
    InputError,
    norm_text,
    passage_norm,
    sha256_file,
)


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


_EDITION = r"\d+\.\d+[a-z]?"
_REV_LABEL = r"Rev(?:ision)?\.?\s+"


def find_authority_passage(
    report: dict[str, Any] | None, fragment: str, family: str, rev: str | None
) -> dict[str, str] | None:
    """Reuse a report row only if it explicitly names this edition."""
    if not report or rev is None:
        return None
    frag = passage_norm(fragment)
    document = re.compile(
        rf"^{re.escape(family)}\s+(?:{_REV_LABEL})?"
        rf"({_EDITION}(?:/{_EDITION})*)(?=\s|$)", re.I,
    )
    for row in report["passages"]:
        match = document.match(row["document"])
        if (match and rev in match[1].lower().split("/")
                and frag and frag in passage_norm(row["exact_passage"])):
            return row
    return None  # caller cites the parsed text and records authority_report_note


# ---------------------------------------------------------------------------
# Parsed standard handling
# ---------------------------------------------------------------------------


class StdRow:
    __slots__ = ("page_ctx", "page_range", "byte_lo", "byte_hi", "bit_lo", "bit_hi",
                 "name", "type_text", "desc", "table_title", "line", "calibration_mode")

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
        if self.is_custom_name():
            return False  # the dash in the Name column is also used for Custom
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


def _page_context(heading: str, family: str | None = None) -> str | None:
    h = heading or ""
    if family == "sff-8472" and re.search(r"\bA2h\b", h, re.I):
        # A2h is the bus address, not the selected upper page. 00h/01h
        # share a user area; 02h/03h have distinct field maps.
        selected = re.search(r"\bPage\s+(0[23])h?\b", h, re.I)
        if selected:
            return selected[1] + "h"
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


_PAGE_FILLER_RE = re.compile(r"^(\d{1,4}|-|<!--\s*image\s*-->)$")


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
    blank, a bare page/line number, a page separator, an image marker, or a repeated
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
    calibration_mode: int | None = None
    enhanced_section = False
    # A table split by a PDF page break continues as a new markdown table
    # with the same header, separated only by blank lines; its first rows
    # carry the previous segment's byte (e.g. SFF-8472 Table 9-17 byte 116
    # bits 5-0).  The carry passes only across such a continuation.
    prev_table: dict[str, Any] | None = None
    idx = 0
    while idx < len(lines):
        line = lines[idx]
        stripped = line.strip()
        heading = line.lstrip("#").strip() if line.startswith("#") else ""
        if heading and not _TABLE_TITLE_RE.match(heading):
            ctx = _page_context(heading, family)
            if ctx:
                page_ctx = ctx
            if family == "sff-8472" and heading[:1].isdigit():
                calibration_mode = (1 if "Calibration Constants for External Calibration Option" in heading
                                    else None)
                enhanced_section = bool(re.match(r"9\.6\s+Additional Enhanced Features\b", heading))
            if family == "cmis" and heading[:1].isdigit():
                # Only numbered headings open or close the memory-map
                # chapters; mid-document junk headings (e.g. a repeated
                # document title) leave the section state alone.
                in_map_section = bool(_CMIS_MAP_SECTION_RE.match(heading))
            table_title = ""
            idx += 1
            continue
        if enhanced_section and re.search(
            r"\bWhen External Calibration bit 4, byte 92 in A0h is set to 0, "
            r"Bytes 56-94 are allocated to Additional Enhanced Features\b", norm_text(stripped), re.I
        ):
            calibration_mode = 0
        caption = heading or stripped
        if _TABLE_TITLE_RE.match(caption):
            # Only a caption followed by its table is a title: a prose
            # sentence that merely starts with "Table N" (e.g. "Table 12-3
            # defines ... address A0h, byte 65") would otherwise refile every
            # later row under the page the sentence mentions.
            nxt = next((l for l in lines[idx + 1:idx + 6] if l.strip()), "")
            if nxt.startswith("|"):
                table_title = caption
                ctx = _page_context(table_title, family)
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
                std, family, header, rows, page_ctx, table_title, carry_in, calibration_mode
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


def _repair_cmis_split_rows(
    rows: list[tuple[int, list[str]]], ncols: int, byte_col: int, bit_col: int, name_col: int,
) -> list[tuple[int, list[str]]]:
    """Recover two complementary layout splits in CMIS register tables."""
    rows = [(line, cells + [""] * max(0, ncols - len(cells))) for line, cells in rows]
    repaired = []
    for i, (line, cells) in enumerate(rows):
        if not cells[byte_col] and i + 1 < len(rows):
            _, following = rows[i + 1]
            if (not cells[bit_col] and cells[name_col] and not following[byte_col]
                    and _parse_bits_cell(following[bit_col]) is not None
                    and all(not c for k, c in enumerate(following) if k != bit_col)):
                # Extraction put the bit index alone on the next line. Keep
                # the name's source line and do not create a whole-byte row.
                cells[bit_col] = following[bit_col]
                following[bit_col] = ""
            elif (_parse_bits_cell(cells[bit_col]) == (4, 7)
                  and _parse_bits_cell(following[bit_col]) == (0, 3) and repaired):
                # The same App Descriptor's two lane counts share a byte.
                # Do not carry the preceding interface ID's byte into the
                # host count when extraction put the address on the low row.
                app = re.fullmatch(r"HostLaneCountApp(\d+)", cells[name_col])
                prev = repaired[-1][1]
                if (app and prev[name_col] == f"MediaInterfaceIDApp{app[1]}"
                        and following[name_col] == f"MediaLaneCountApp{app[1]}"
                        and prev[byte_col].isdigit() and following[byte_col].isdigit()
                        and int(following[byte_col]) == int(prev[byte_col]) + 1):
                    cells[byte_col] = following[byte_col]
        if any(cells):
            repaired.append((line, cells))
    return repaired


def _ingest_table(
    std: ParsedStandard,
    family: str,
    header: list[str],
    rows: list[tuple[int, list[str]]],
    page_ctx: str | None,
    table_title: str,
    carry_in: int | None = None,
    calibration_mode: int | None = None,
) -> int | None:
    """Ingest one markdown table; returns the last carried byte (for a
    page-break continuation of the same table)."""
    norm_header = [norm_text(h).lower() for h in header]
    ncols = len(header)
    if family == "sff-8472":
        if norm_header == ["byte address", "contents", "significance"] or (
            norm_header[:2] == ["a0h", "value"]
        ):
            # An encoding example and code-value enumerations respectively,
            # not declarations of reserved locations or access permissions.
            return None
        norm_header = ["bit" if re.fullmatch(r"bit \d+", h) else h for h in norm_header]
        half = ncols // 2
        if norm_header[:half] == norm_header[half:] and norm_header[:2] == ["a0h", "bit"]:
            # The PDF prints two columns of A0h bit definitions side by side.
            # Read both, without carrying byte numbers across the gutter.
            for start in (0, half):
                _ingest_table(std, family, header[start:start + half],
                              [(line, cells[start:start + half]) for line, cells in rows],
                              page_ctx, table_title, calibration_mode=calibration_mode)
            return None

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

    if family == "cmis" and bit_col is not None and name_col is not None and type_col is not None:
        rows = _repair_cmis_split_rows(rows, ncols, byte_col, bit_col, name_col)
    carry_byte: int | None = carry_in
    carry_type = ""  # last non-empty Type cell in this table
    bare_access_line = None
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
        if family == "cmis":
            # Recover a wrapped Type only when the preceding physical line
            # supplied a bare access token, not from a stale unrelated row.
            if (not reserved_named and bare_access_line == line_no - 1
                    and re.fullmatch(r"(?:Rqd|Adv|Opt|Cnd)\.?", type_text, re.I)):
                type_text = f"{carry_type} {type_text}"
            bare_access_line = (line_no if not reserved_named and re.sub(r"\s*/\s*", "/", type_text.lower())
                                in {t for t, _ in _CMIS_ACCESS_TOKENS} else None)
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
            calibration_mode=calibration_mode if ctx == "a2h" and 56 <= span[0] <= span[1] <= 94 else None,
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
    t = re.sub(r"\s*/\s*", "/", norm_text(type_text).lower())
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
    fragment = conv.get("edition_fragments", {}).get(rev, conv["fragment"])
    line = std.find_passage_line(fragment)
    if line is None:
        message = (
            f"Convention passage for {family}/{key} not found in parsed standard "
            f"{std.filename}: {fragment!r}"
        )
        if mismatches is not None:
            _record_passage_error(mismatches, family, key, std, rev, message)
        return None, {"kind": KIND_PASSAGE_NOT_FOUND, "message": message}
    report_row = find_authority_passage(report, fragment, family, rev)
    citation = {
        "document": report_row["document"] if report_row else std.filename,
        "clause": report_row["clause_or_table"] if report_row else f"line {line}",
        "passage": fragment,
        "source_file": std.filename,
        "source_line": line,
        # Only a report row that carries the passage is cited as reused
        # research; otherwise the citation rests on the parsed standard text
        # alone (primary authority, verified above) and says so.
        "authority_report": (report or {}).get("path") if report_row else None,
    }
    if report_row is None:
        citation["authority_report_note"] = (
            "no row of the completed authority report carries this passage for this edition; cited "
            "from the parsed standard text"
        )
    return citation, None


def _cover_edition(family: str, text: str) -> str | None:
    """Read the primary edition from the parsed cover, not revision history."""
    title = (r"Common Management Interface Specification \(CMIS\)"
             if family == "cmis" else re.escape(family))
    # CMIS exports in the primary map merge the title and edition; the SFF
    # exports may separate them with subtitle lines. Both are near the front.
    label = re.compile(rf"^{_REV_LABEL}({_EDITION})(?=\s|$)", re.I)
    title_line = re.compile(rf"^{title}(?=\s|$)", re.I)
    saw_sff_title = False
    for raw in text.splitlines()[:40]:
        line = norm_text(raw.lstrip("#"))
        heading = title_line.match(line)
        if heading:
            remainder = line[heading.end():].lstrip()
            if match := label.match(remainder):
                return match[1].lower()
            saw_sff_title |= family != "cmis" and not remainder
        elif saw_sff_title and (match := label.match(line)):
            return match[1].lower()
    return None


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
    edition = _cover_edition(family, std.text)
    if edition != rev:
        mismatches.append({
            "kind": KIND_BORROWING if edition is not None else KIND_MISSING_STANDARD,
            "revision": rev,
            "file": filename,
            "message": (
                f"Expected {family} edition {rev} in {filename}; its cover "
                + (f"identifies edition {edition}" if edition else "does not identify the edition")
            ),
        })
        return None
    # Rows that could not be ingested are errors that reach the receipt:
    # standard content is never silently dropped.
    mismatches.extend({**error, "revision": rev} for error in std.ingest_errors)
    standard_files.append({"revision": rev, "file": filename, "sha256": std.sha256})
    return std
