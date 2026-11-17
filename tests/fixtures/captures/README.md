# Capture layouts

`open_path` detects the layout. The caller never names it. The tests in
`crates/openxcvr/tests/unified_capture_layouts.rs` build every layout at
runtime from the corpus under `tests/fixtures/{cmis,sff-8636,sff-8472}`. This
directory holds no fixture bytes and no committed copies.

## `<stem>.lower.bin` with `page-NNh.bin` siblings

A paged capture is one file per slice. Lower memory is
`<stem>.lower.bin` (128 bytes). Each upper page is
`<stem>.page-NNh.bin`, with `NN` two lowercase hex digits (128 bytes). The
stem path itself has no suffix: `open_path` finds the labelled siblings in
the same directory.

`open_path` recognises a file whose name ends in `.<label>.bin` for
`lower` or `page-NNh`, then loads every sibling of that stem and label
family. `tools/oom-to-bin.py`, `tools/fboss-to-bin.py`, and
`tools/optoe-to-bin.py` write this layout. The corpus checkouts under
`cmis/` and `sff-8636/` are examples.

## `a0h` / `a2h` pair

An SFF-8472 capture is `<stem>.a0h.bin` and `<stem>.a2h.bin`. A0h is the
base ID (128 or 256 bytes in this corpus). A2h is the diagnostics window
(256 bytes here).

`open_path` recognises either filename and loads both siblings. The same
extraction tools write the pair when the module is SFF-8472. See
`sff-8472/`.

## Directory holding one capture

A directory whose only capture is one stem set (the labelled `.bin` files
above) or one unlabelled file is that capture. Markdown companions are
ignored. More than one capture is an error that names them.

`open_path` groups labelled siblings by stem and treats every other
non-Markdown file as its own capture. The unlabelled file is then recognised
by the dense-image or ethtool rules below, so a directory that holds one
saved `ethtool -m` text file opens as that text. A checkout of one fixture
stem, or a directory a capture tool was pointed at, has this shape.

## Dense image

One unlabelled binary file. For a paged module the first 128 bytes are lower
memory and upper page `N` occupies `128 * (N + 1) .. 128 * (N + 2)`, at most
257 chunks of 128. Gaps in a shorter image are simply absent; a full image
zero-fills gaps. SFF-8636's 640-byte ioctl image is lower memory plus pages
00h–03h, which is that map: `qsfp.c` `sff8636_memory_map_init_buf` sets the
page 03h base to `id + 3 * 128` and reads the upper half at offsets 128–255,
so page `N`'s upper half is at `128 * (N + 1)`.

When bytes 0–1 classify as SFF-8472, A0h is `0..256` and A2h is `256..512`.

`open_path` uses this for any existing file that is not a labelled sibling
and is not ethtool text, and for the single unlabelled file in a directory.
`ethtool -m DEV hex on` without a page (the linear form below) prints these
bytes. A raw `cat` of a kernel `eeprom` file is the same map; see the next
section.

## Kernel `eeprom` dump

A dump of `/sys/bus/i2c/devices/<bus>-0050/eeprom` or
`/sys/class/xcvr/xcvr<N>/eeprom` is not a separate layout.
`crates/openxcvr-transports/src/eeprom_file.rs` documents the map both files
implement (`optoe_translate_offset` in the kernel's `core/optoe_compat.c`):

- paged QSFP/CMIS, 32896 bytes: lower memory at `0..128`, upper page `N` at
  `128 + N * 128 .. 256 + N * 128`
- SFP, 512 bytes: A0h at `0..256`, A2h page 0 at `256..512`

That is the dense image above, byte for byte, so `open_path` opens the dump
through the unlabelled-file path. There is no second offset map. A real
`cat` stops at the first absent upper page (`read` returns `ENODATA`), so a
dump may be truncated on any 128-byte page boundary; bytes past the file are
absent rather than zero.

`cat <eeprom> > module.bin` produces it. `tools/optoe-to-bin.py --sysfs`
reads the same file but writes the labelled slices instead.

## Saved `ethtool -m` hex

`open_path` treats a file as this layout when it is valid UTF-8 and its
first non-blank line is `Offset` plus whitespace plus `Values`, an
`I2C Address:` line, a `Bank:` line, or a `Page:` line. The same test
applies to the one unlabelled file in a directory. Anything else stays a
binary dense image. JSON (`ethtool --json`) is not accepted.

The grammar is ethtool's, from kernel.org master. Saved files may use CRLF,
trailing whitespace, either hex case, and an offset with or without a `0x`
prefix. Anything else is refused as invalid data, naming the line.

`dump_hex` (`ethtool.c`, the `Offset`/`Values` printer) writes

```
Offset		Values
------		------
0x0000:		xx xx ...
```

with `0x%04x:` at the start of every 16 bytes and `%02x ` for each byte.

### Linear form

`ethtool -m DEV hex on`, with no page, bank, or i2c argument, falls back to
the ioctl and prints one `dump_hex` block at offset 0 (`netlink/module-eeprom.c`
around the hex/raw ioctl-fallback check; `ethtool.c` passes the EEPROM bytes
to `dump_hex`). The bytes are the dense image: SFF-8079 is 256 bytes (A0h),
SFF-8472 is 512 (A0h then A2h), and SFF-8636 is 256 (lower plus page 00h) or
640 (through page 03h, as above). `open_path` hands them to the dense path.

### Per-page form

`ethtool -m DEV hex on pages` prints one block per page through
`module_dump_eeprom_hex` at the end of `module-common.c`:

- optional `I2C Address: 0x%02x` for SFF-8079/8472 only (`sfpid.c`
  `sff8079_hex_dump`, 128 bytes of A0h at `0x50` and of A2h at `0x51`)
- optional `Bank: 0x%x` for CMIS only (`cmis.c` `cmis_hex_dump`)
- always `Page: 0x%x`, a blank line, a `dump_hex` block, and a blank line

Lower memory starts at offset `0x0000` (128 bytes). Each upper page starts
at offset `0x0080` (128 bytes). `open_path` maps I2C `0x50` to `a0h`, I2C
`0x51` to `a2h`, page 0 at offset 0 to `lower`, and page `P` at offset
`0x0080` to `page-PPh`. A bank other than 0 is refused; those bytes are not
dropped.

SFF-8636's per-page dump (`qsfp.c` `sff8636_hex_dump`) uses the `Page:` line
and no bank or I2C line. The parser accepts every page the text names, not
only the pages that dump happens to request.

### Explicit page

`ethtool -m DEV page N hex on` prints one `dump_hex` block at offset
`0x0080` and no `Page:` line (`netlink/module-eeprom.c` `eeprom_dump_hex`).
The page number is not in the text, so `open_path` refuses the file.

`tools/optoe-to-bin.py` reads `ethtool -m` while capturing, but it writes
labelled `.bin` slices. Pasting or redirecting the hex print is what leaves
this text layout on disk.
