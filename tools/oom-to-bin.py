#!/usr/bin/env python3
"""Convert OCP OOM module_data text dumps to canonical .bin files.

Source: https://github.com/opencomputeproject/oom (MIT, OCP, 2016)

Two text formats are auto-detected:
  1. `;FCC SETUP / ;FORMAT: 1` — Finisar factory FCC test setup (SFP+ family).
  2. `EEPROM Setup / FORMAT 1` — QSFP module dump.

Usage:
    tools/oom-to-bin.py <input.txt> <output_stem>
"""
from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from openxcvr_tools.capture_convert import (  # noqa: E402
    parse_hex_tokens,
    report_written,
    write_bin_slice,
    write_paged_slices,
)


def detect_format(text: str) -> str:
    head = text[:200]
    if ";FCC SETUP" in head and ";FORMAT:" in head:
        return "fcc-setup"
    if "EEPROM Setup" in head and "FORMAT 1" in head:
        return "eeprom-setup"
    raise ValueError("Unrecognized OOM format (expected ;FCC SETUP or EEPROM Setup header)")


def _bytes_from_data_line(line: str, *, group_size: int) -> bytes:
    if ":" not in line:
        return b""
    _, payload = line.split(":", 1)
    return parse_hex_tokens(payload, allow_words=True, context=line)


def parse_fcc_setup(text: str) -> dict[int, bytes]:
    """Return {table_id: bytes}. Table 0 = bytes 0-127, Table 1 = bytes 128-255."""
    pages: dict[int, bytes] = {}
    current_table: int | None = None
    expected_count: int | None = None
    buf = bytearray()
    for raw in text.splitlines():
        line = raw.rstrip()
        if not line:
            continue
        if line.startswith(";Table:"):
            if current_table is not None:
                _flush_fcc(pages, current_table, bytes(buf), expected_count)
            current_table = int(line.split(":", 1)[1].strip())
            expected_count = None
            buf = bytearray()
            continue
        if line.startswith(";Total bytes:"):
            expected_count = int(line.split(":", 1)[1].strip())
            continue
        if line.startswith(";") or current_table is None:
            continue
        buf.extend(_bytes_from_data_line(line, group_size=4))
    if current_table is not None:
        _flush_fcc(pages, current_table, bytes(buf), expected_count)
    return pages


def _flush_fcc(pages: dict[int, bytes], table: int, data: bytes, expected: int | None) -> None:
    if expected is not None and len(data) != expected:
        raise ValueError(f"FCC table {table}: expected {expected} bytes, got {len(data)}")
    pages[table] = data


def parse_eeprom_setup(text: str) -> dict[tuple[int, int], bytes]:
    """Return {(table_id, page_id): bytes} from `EEPROM Setup / FORMAT 1` text."""
    slices: dict[tuple[int, int], bytes] = {}
    table_id: int | None = None
    page_id: int | None = None
    byte_start: int | None = None
    byte_end: int | None = None
    buf = bytearray()
    header_re = re.compile(r"!Index:\s*Table\s+0x([0-9A-Fa-f]+):\s*0x([0-9A-Fa-f]+)")
    bytes_re = re.compile(r"!Bytes:\s*([0-9A-Fa-f]+)\s*-\s*([0-9A-Fa-f]+)")
    for raw in text.splitlines():
        line = raw.rstrip()
        if not line:
            continue
        m = header_re.match(line)
        if m:
            if table_id is not None and byte_start is not None and byte_end is not None:
                _flush_eeprom(slices, table_id, page_id, byte_start, byte_end, bytes(buf))
            table_id = int(m.group(1), 16)
            page_id = int(m.group(2), 16)
            byte_start = byte_end = None
            buf = bytearray()
            continue
        m = bytes_re.match(line)
        if m:
            byte_start = int(m.group(1), 16)
            byte_end = int(m.group(2), 16)
            continue
        if line.startswith("!") or table_id is None:
            continue
        buf.extend(_bytes_from_data_line(line, group_size=1))
    if table_id is not None and byte_start is not None and byte_end is not None:
        _flush_eeprom(slices, table_id, page_id, byte_start, byte_end, bytes(buf))
    return slices


def _flush_eeprom(
    slices: dict[tuple[int, int], bytes],
    table_id: int,
    page_id: int | None,
    byte_start: int,
    byte_end: int,
    data: bytes,
) -> None:
    expected = byte_end - byte_start + 1
    if len(data) != expected:
        raise ValueError(
            f"QSFP table {table_id} (page 0x{page_id:02X}): expected {expected} bytes "
            f"({byte_start:#x}-{byte_end:#x}), got {len(data)}"
        )
    slices[(table_id, page_id if page_id is not None else 0)] = data


def write_sfp_outputs(stem: Path, pages: dict[int, bytes]) -> list[Path]:
    """SFP+ FCCABY: write concatenated Tables 0+1 as `<stem>.a2h.bin` (256 bytes)."""
    if 0 not in pages or 1 not in pages:
        raise ValueError(f"FCC setup missing Tables 0+1: have {sorted(pages)}")
    return [write_bin_slice(stem, "a2h", pages[0] + pages[1])]


def write_sfp_eeprom_output(stem: Path, raw: bytes) -> list[Path]:
    """SFP+ EEPROM*.txt raw 128-byte binary blob -> `<stem>.a0h.bin`."""
    return [write_bin_slice(stem, "a0h", raw)]


_QSFP_ALLOWED_PAGES = frozenset({0x00, 0x01, 0x02, 0x03})


def write_qsfp_outputs(stem: Path, slices: dict[tuple[int, int], bytes]) -> list[Path]:
    """QSFP: produce `<stem>.lower.bin` + `<stem>.page-NNh.bin` per upper page."""
    if (0x0000, 0x00) not in slices:
        raise ValueError("QSFP dump missing Table 0x0000 (Lower memory 0-127)")
    upper_pages: dict[int, bytes] = {}
    for (table_id, page_id), data in sorted(slices.items()):
        if table_id == 0x0000:
            continue
        if page_id not in _QSFP_ALLOWED_PAGES:
            print(
                f"warning: skipping unknown page 0x{page_id:02X} (table 0x{table_id:04X})",
                file=sys.stderr,
            )
            continue
        upper_pages[page_id] = data
    return write_paged_slices(
        stem,
        lower=slices[(0x0000, 0x00)][:128],
        upper_pages=upper_pages,
    )


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("input", type=Path, help="OOM module_data text file (or raw 128-byte EEPROM blob)")
    p.add_argument("stem", type=Path, help="Output path stem (without suffix)")
    args = p.parse_args(argv)

    raw_bytes = args.input.read_bytes()
    if len(raw_bytes) == 128 and not raw_bytes.startswith(b";") and not raw_bytes.startswith(b"E"):
        outs = write_sfp_eeprom_output(args.stem, raw_bytes)
    else:
        text = raw_bytes.decode("ascii", errors="replace")
        fmt = detect_format(text)
        if fmt == "fcc-setup":
            outs = write_sfp_outputs(args.stem, parse_fcc_setup(text))
        else:
            outs = write_qsfp_outputs(args.stem, parse_eeprom_setup(text))
    report_written(outs)
    return 0


if __name__ == "__main__":
    sys.exit(main())
