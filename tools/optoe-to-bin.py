#!/usr/bin/env python3
"""Extract real transceiver EEPROMs from SONiC / OPTOE-based Linux platforms
into canonical per-page `.bin` files matching the openxcvr.page.v1 schema topology.

Read paths (priority order):

    1. `ethtool --module-eeprom-page` (ethtool v5.x+; arbitrary page+offset reads).
    2. `ethtool -m <iface> hex on raw on` (older ethtool; Lower + first Upper page).
    3. Direct sysfs read at `/sys/bus/i2c/devices/<bus>-0050/eeprom`.
    4. SONiC `sfputil show eeprom-pages -p <port>` (last-resort; SONiC-only).

Outputs:

    <stem>.a0h.bin              SFP A0h base ID memory (SFF-8472)
    <stem>.a2h.bin              SFP A2h diagnostics (SFF-8472)
    <stem>.lower.bin            Lower memory (SFF-8636 / CMIS)
    <stem>.page-NNh.bin         Upper Page 0xNN (SFF-8636 / CMIS)
    <stem>.md                   Draft provenance — REQUIRES MANUAL REVIEW

Usage:
    sudo tools/optoe-to-bin.py --interface Ethernet0 --stem /tmp/myswitch-port-0
    sudo tools/optoe-to-bin.py --sysfs /sys/bus/i2c/devices/2-0050/eeprom --stem /tmp/myswitch-port-0
    sudo tools/optoe-to-bin.py --sysfs-a0h /sys/bus/i2c/devices/2-0050/eeprom --stem /tmp/myswitch-port-1
"""
from __future__ import annotations

import argparse
from pathlib import Path
import re
import shutil
import subprocess
import sys

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from openxcvr_tools.capture_convert import (  # noqa: E402
    IDENTIFIER_LABELS,
    IDENTIFIER_TO_SPEC,
    decode_ascii_field as _decode_ascii_field,
    decode_oui as _decode_oui,
    detect_spec as _detect_spec_shared,
    page_bin_path,
    parse_hex_tokens,
    parse_offset_hex_lines,
    render_provenance_md as _render_provenance_md_shared,
    report_written,
    upper_page_tag,
    write_bin_slice,
    write_paged_slices,
)

# CMIS upper pages worth probing on every QSFP-DD/OSFP module.
CMIS_PROBE_PAGES = [
    0x00, 0x01, 0x02,
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16,
    0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27,
    0x2C, 0x2D, 0x2F,
]

SFF8636_PAGES = [0x00, 0x01, 0x02, 0x03, 0x20, 0x21]


class ReadError(RuntimeError):
    """Raised when a read path fails. Caller can fall through to the next path."""


def _check_command_exists(cmd: str) -> bool:
    return shutil.which(cmd) is not None


def _run(cmd: list[str]) -> str:
    """Run a subprocess; return stdout as text; raise ReadError on failure."""
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, check=False, timeout=30)
    except FileNotFoundError as e:
        raise ReadError(f"command not found: {cmd[0]}") from e
    except subprocess.TimeoutExpired as e:
        raise ReadError(f"timeout: {' '.join(cmd)}") from e
    if proc.returncode != 0:
        raise ReadError(
            f"{' '.join(cmd)} failed (exit {proc.returncode}): {proc.stderr.strip()}"
        )
    return proc.stdout


def read_via_ethtool_paged(interface: str, page: int, offset: int = 0, length: int = 128) -> bytes:
    """Read one page slice via `ethtool --module-eeprom-page` (v5.x+)."""
    out = _run([
        "ethtool", "--module-eeprom-page", interface,
        "page", str(page), "offset", str(offset), "length", str(length),
    ])
    return _parse_ethtool_hex(out, expected_bytes=length)


def read_via_ethtool_legacy(interface: str) -> bytes:
    """Read EEPROM via `ethtool -m <iface> hex on raw on`."""
    out = _run(["ethtool", "-m", interface, "hex", "on", "raw", "on"])
    return _parse_ethtool_hex(out, expected_bytes=None)


_HEX_LINE_RE = re.compile(r"^\s*(?:0x)?[0-9a-fA-F]+:\s*((?:[0-9a-fA-F]{2}\s*)+)")


def _parse_ethtool_hex(text: str, *, expected_bytes: int | None) -> bytes:
    """Parse `ethtool -m ... hex on` output into raw bytes."""
    data = parse_offset_hex_lines(text, _HEX_LINE_RE, group_index=1)
    if expected_bytes is not None and len(data) != expected_bytes:
        raise ReadError(
            f"ethtool returned {len(data)} bytes, expected {expected_bytes}"
        )
    return data


def read_via_sysfs(eeprom_path: Path, page: int | None = None, length: int = 128, offset: int = 0) -> bytes:
    """Read EEPROM bytes via direct OPTOE sysfs."""
    seek_offset = offset if page is None else (128 + page * 128 + offset)
    try:
        with eeprom_path.open("rb") as f:
            f.seek(seek_offset)
            data = f.read(length)
    except OSError as e:
        raise ReadError(f"sysfs {eeprom_path} at offset {seek_offset}: {e}") from e
    if len(data) != length:
        raise ReadError(
            f"sysfs {eeprom_path} returned {len(data)} bytes at offset {seek_offset}, "
            f"expected {length} (driver may not support flat-offset paging)"
        )
    return data


def read_via_sfputil_pages(port: str) -> dict[int, bytes]:
    """Read all available pages via SONiC `sfputil show eeprom-pages -p <port>`."""
    return _parse_sfputil_pages(_run(["sfputil", "show", "eeprom-pages", "-p", port]))


_SFPUTIL_PAGE_HEADER_RE = re.compile(r"Page\s+(0x[0-9a-fA-F]+|\d+|Lower)\s*:?", re.IGNORECASE)
_SFPUTIL_HEX_LINE_RE = re.compile(r"^\s*(?:0x)?([0-9a-fA-F]{2,4}):?\s*((?:[0-9a-fA-F]{2}\s*)+)")


def _parse_sfputil_pages(text: str) -> dict[int, bytes]:
    """Parse sfputil eeprom-pages output into `{page_id: 128-byte slice}` (-1 = Lower)."""
    pages: dict[int, bytearray] = {}
    current: int | None = None
    for line in text.splitlines():
        hdr = _SFPUTIL_PAGE_HEADER_RE.match(line)
        if hdr:
            tok = hdr.group(1).lower()
            current = -1 if tok == "lower" else int(tok, 0)
            pages.setdefault(current, bytearray())
            continue
        if current is None:
            continue
        m = _SFPUTIL_HEX_LINE_RE.match(line)
        if m:
            pages[current].extend(parse_hex_tokens(m.group(2)))
    return {k: bytes(v[:128]) for k, v in pages.items() if len(v) > 0}


def detect_spec(lower_bytes: bytes) -> str:
    return _detect_spec_shared(lower_bytes, error_cls=ReadError)


def extract_sfp(stem: Path, *, interface: str | None, sysfs_a0h: Path | None, sysfs_a2h: Path | None) -> list[Path]:
    """SFF-8472: dump A0h + A2h via a combined or legacy two-file window."""
    written: list[Path] = []

    if interface and _check_command_exists("ethtool"):
        try:
            a0h = read_via_ethtool_legacy(interface)[:256]
        except ReadError:
            a0h = b""
    elif sysfs_a0h:
        a0h = read_via_sysfs(sysfs_a0h, page=None, length=256, offset=0)
    else:
        raise ReadError("no input source for A0h — pass --interface or --sysfs-a0h")

    written.append(write_bin_slice(stem, "a0h", a0h))

    a2h = b""
    try:
        if sysfs_a2h:
            a2h = read_via_sysfs(sysfs_a2h, length=256, offset=0)
        elif sysfs_a0h:
            a2h = read_via_sysfs(sysfs_a0h, length=256, offset=256)
        elif interface and _check_command_exists("ethtool"):
            a2h = read_via_ethtool_paged(interface, page=1, offset=0, length=256)
    except ReadError as e:
        print(f"warning: A2h read failed ({e}); skipping A2h", file=sys.stderr)

    if a2h:
        written.append(write_bin_slice(stem, "a2h", a2h))
    else:
        print(
            f"warning: no A2h memory captured for {stem.name}. "
            f"Use --sysfs-a0h <bus>-0050/eeprom for combined optoe-compat, "
            f"or --sysfs-a2h <bus>-0051/eeprom for legacy two-file drivers",
            file=sys.stderr,
        )

    return written


def extract_paged(
    stem: Path,
    *,
    spec: str,
    interface: str | None,
    sysfs: Path | None,
    sfputil_port: str | None,
) -> list[Path]:
    """SFF-8636 or CMIS: dump Lower (128B) + each upper page slice."""
    pages_to_probe = SFF8636_PAGES if spec == "sff-8636" else CMIS_PROBE_PAGES

    if sfputil_port and _check_command_exists("sfputil"):
        try:
            return _emit_paged_outputs(stem, read_via_sfputil_pages(sfputil_port))
        except ReadError as e:
            print(f"info: sfputil failed ({e}); falling back to ethtool/sysfs", file=sys.stderr)

    def _read_page(page: int | None) -> bytes:
        if interface and _check_command_exists("ethtool"):
            try:
                if page is None:
                    return read_via_ethtool_paged(interface, page=0, offset=0, length=128)
                return read_via_ethtool_paged(interface, page=page, offset=128, length=128)
            except ReadError as e_ethtool:
                if sysfs is None:
                    raise
                print(f"info: ethtool page {page} failed ({e_ethtool}); falling back to sysfs", file=sys.stderr)
        if sysfs:
            return read_via_sysfs(sysfs, page=page, length=128, offset=0)
        raise ReadError(f"no input source for page {page}")

    written: list[Path] = [write_bin_slice(stem, "lower", _read_page(None))]

    for page in pages_to_probe:
        try:
            data = _read_page(page)
        except ReadError as e:
            print(f"info: skipping page 0x{page:02x} (not present): {e}", file=sys.stderr)
            continue
        if len(data) != 128:
            print(f"warning: page 0x{page:02x} returned {len(data)} bytes; skipping", file=sys.stderr)
            continue
        if data == b"\x00" * 128:
            print(f"info: page 0x{page:02x} all-zero; skipping (not advertised)", file=sys.stderr)
            continue
        written.append(write_bin_slice(stem, upper_page_tag(page), data))

    return written


def _emit_paged_outputs(stem: Path, pages: dict[int, bytes]) -> list[Path]:
    """Emit Lower + per-page `.bin` from a `{page_id: bytes}` dict (-1 = Lower)."""
    return write_paged_slices(
        stem,
        lower=pages.get(-1),
        upper_pages={pid: data for pid, data in pages.items() if pid >= 0},
    )


def render_provenance_md(
    stem: Path,
    spec: str,
    lower_bytes: bytes,
    page0_or_a0h: bytes,
    *,
    captured_from: dict[str, str | None],
    notes: str | None,
) -> str:
    return _render_provenance_md_shared(
        stem,
        spec,
        lower_bytes,
        page0_or_a0h,
        captured_from=captured_from,
        notes=notes,
        tool_name="tools/optoe-to-bin.py",
    )


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("--stem", type=Path, required=True, help="output path stem (e.g., /tmp/myswitch-port-0)")
    src = p.add_argument_group("input source (choose at least one)")
    src.add_argument("--interface", help="network interface (e.g., Ethernet0); used with `ethtool`")
    src.add_argument("--sysfs", type=Path, help="OPTOE sysfs eeprom path (QSFP+/CMIS)")
    src.add_argument(
        "--sysfs-a0h",
        type=Path,
        help="SFP sysfs path (0050; A2h auto-read at offset 256 for combined optoe-compat)",
    )
    src.add_argument(
        "--sysfs-a2h",
        type=Path,
        help="Legacy separate SFP A2h sysfs path (0051; read at offset 0)",
    )
    src.add_argument("--sfputil-port", help="SONiC sfputil port (last resort)")
    p.add_argument(
        "--spec",
        choices=["auto", "sff-8472", "sff-8636", "cmis"],
        default="auto",
        help="force a spec family (default: auto-detect from byte 0)",
    )
    p.add_argument("--no-md", action="store_true", help="skip generating the .md provenance template")
    p.add_argument("--notes", help="freeform notes inserted into the .md provenance template")
    args = p.parse_args(argv)

    if not (args.interface or args.sysfs or args.sysfs_a0h or args.sfputil_port):
        p.error("at least one input source required (--interface / --sysfs / --sysfs-a0h / --sfputil-port)")

    if args.spec == "auto":
        try:
            if args.interface and _check_command_exists("ethtool"):
                first = read_via_ethtool_legacy(args.interface)[:128]
            elif args.sysfs:
                first = read_via_sysfs(args.sysfs, page=None, length=128, offset=0)
            elif args.sysfs_a0h:
                first = read_via_sysfs(args.sysfs_a0h, page=None, length=128, offset=0)
            elif args.sfputil_port:
                pages = read_via_sfputil_pages(args.sfputil_port)
                first = pages.get(-1) or pages.get(0) or b""
            else:
                p.error("auto-detect requires at least one input source")
                return 2
        except ReadError as e:
            print(f"error: cannot read for spec auto-detection: {e}", file=sys.stderr)
            return 1
        try:
            spec = detect_spec(first)
        except ReadError as e:
            print(f"error: {e}", file=sys.stderr)
            return 1
    else:
        spec = args.spec
        first = b""

    print(f"info: detected spec family = {spec}", file=sys.stderr)

    if spec == "sff-8472":
        if not (args.interface or args.sysfs_a0h):
            p.error("SFF-8472 requires --interface or --sysfs-a0h")
        written = extract_sfp(
            args.stem,
            interface=args.interface,
            sysfs_a0h=args.sysfs_a0h,
            sysfs_a2h=args.sysfs_a2h,
        )
    else:
        written = extract_paged(
            args.stem,
            spec=spec,
            interface=args.interface,
            sysfs=args.sysfs or args.sysfs_a0h,
            sfputil_port=args.sfputil_port,
        )

    report_written(written)

    if not args.no_md and written:
        lower_path = page_bin_path(args.stem, "lower")
        a0h_path = page_bin_path(args.stem, "a0h")
        page0_path = page_bin_path(args.stem, "page-00h")
        if spec == "sff-8472" and a0h_path.exists():
            lower_bytes = a0h_path.read_bytes()
            page0 = lower_bytes
        elif lower_path.exists() and page0_path.exists():
            lower_bytes = lower_path.read_bytes()
            page0 = page0_path.read_bytes()
        else:
            lower_bytes = first or b""
            page0 = b""

        captured_from = {
            "interface": args.interface,
            "sysfs": str(args.sysfs) if args.sysfs else None,
            "sysfs_a0h": str(args.sysfs_a0h) if args.sysfs_a0h else None,
            "sysfs_a2h": str(args.sysfs_a2h) if args.sysfs_a2h else None,
            "sfputil_port": args.sfputil_port,
        }
        md = render_provenance_md(
            args.stem, spec, lower_bytes, page0,
            captured_from=captured_from, notes=args.notes,
        )
        md_path = args.stem.with_suffix(".md")
        md_path.write_text(md)
        print(f"wrote {md_path} (draft — review before submitting upstream)")

    return 0


__all__ = [
    "CMIS_PROBE_PAGES",
    "IDENTIFIER_LABELS",
    "IDENTIFIER_TO_SPEC",
    "ReadError",
    "SFF8636_PAGES",
    "_decode_ascii_field",
    "_decode_oui",
    "detect_spec",
    "extract_paged",
    "extract_sfp",
    "main",
    "read_via_ethtool_legacy",
    "read_via_ethtool_paged",
    "read_via_sfputil_pages",
    "read_via_sysfs",
    "render_provenance_md",
]


if __name__ == "__main__":
    sys.exit(main())
