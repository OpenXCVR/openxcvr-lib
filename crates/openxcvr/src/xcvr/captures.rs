//! Saved `ethtool -m` hex dumps.
//!
//! The grammar is ethtool's (kernel.org master). It is described here and
//! implemented independently; no ethtool source is copied.
//!
//! Linear form, `ethtool -m DEV hex on` with no page, bank, or i2c argument:
//! the ioctl fallback (`netlink/module-eeprom.c` around the hex/raw dump
//! check, `ethtool.c` `dump_hex` call near the module EEPROM print) emits one
//! [`dump_hex`](https://git.kernel.org/pub/scm/network/ethtool/ethtool.git/tree/ethtool.c)
//! block (`ethtool.c` `dump_hex`, `Offset`/`Values` then `0x%04x:` rows)
//! starting at offset 0. Those bytes are the dense image and are opened with
//! [`super::open::Bytes::Flat`]. SFF-8636's 640-byte image places page `N`'s
//! upper half at `128 * (N + 1)` (`qsfp.c` `sff8636_memory_map_init_buf`,
//! page 03h at `id + 3 * 128`, read from offsets 128..256).
//!
//! Per-page form, `ethtool -m DEV hex on pages`: `module_dump_eeprom_hex`
//! (end of `module-common.c`) prints an optional `I2C Address: 0x%02x` line
//! (SFF-8079/8472, `sfpid.c` `sff8079_hex_dump`), an optional `Bank: 0x%x`
//! line (CMIS, `cmis.c` `cmis_hex_dump`), then always `Page: 0x%x`, a blank
//! line, one `dump_hex` block, and a blank line. Lower memory starts at
//! offset `0x0000` (128 bytes). Each upper page starts at offset `0x0080`
//! (128 bytes). Blocks are opened with [`super::open::Bytes::Pages`]:
//! I2C `0x50` is `a0h`, I2C `0x51` is `a2h`, page 0 at offset 0 is `lower`,
//! and page `P` at offset `0x0080` is `page-PPh`. Bank 0 is the only bank
//! the capture model holds; any other bank is refused. Every per-page block
//! is exactly 128 bytes, and an I2C block's `Page:` line is `0x0`.
//!
//! A single explicit page (`ethtool -m DEV page N hex on`) is one `dump_hex`
//! block at offset `0x0080` with no `Page:` line. The page number is not in
//! the text, so the block is refused.
//!
//! Saved files may use CRLF, trailing whitespace, either hex case, and an
//! offset with or without `0x`. Any other departure is
//! [`super::ErrorKind::InvalidData`]: the path is the subject and the message
//! names the line and what was expected.

use super::open::{open_bytes, Bytes};
use super::{ErrorKind, OpenOptions, Xcvr, XcvrError};
use std::path::Path;

/// True when `bytes` are UTF-8 and the first non-blank line is an ethtool
/// hex header rather than a binary image.
pub(crate) fn is_ethtool_text(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    text.split('\n')
        .map(str::trim_end)
        .find(|line| !line.is_empty())
        .is_some_and(is_ethtool_banner)
}

/// Parse saved ethtool hex and open it. `bytes` must already have passed
/// [`is_ethtool_text`]; a grammar failure is invalid data, not a dense image.
pub(crate) fn open_saved_ethtool(
    path: &Path,
    bytes: &[u8],
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| invalid_data(path, 1, "expected UTF-8 ethtool hex"))?;
    match parse(text) {
        Ok(Parsed::Flat(data)) => open_bytes(Bytes::Flat(&data), options),
        Ok(Parsed::Pages(pages)) => {
            let view: Vec<(&str, &[u8])> = pages
                .iter()
                .map(|(label, data)| (label.as_str(), data.as_slice()))
                .collect();
            open_bytes(Bytes::Pages(&view), options)
        }
        Err(error) => Err(invalid_data(path, error.line, &error.expected)),
    }
}

fn invalid_data(path: &Path, line: usize, expected: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        Some(path.display().to_string()),
        format!(
            "Supplied bytes cannot be decoded: line {line}: {expected}: {}.",
            path.display()
        ),
    )
}

fn is_ethtool_banner(line: &str) -> bool {
    is_offset_header(line)
        || line.starts_with("I2C Address:")
        || line.starts_with("Bank:")
        || line.starts_with("Page:")
}

fn is_offset_header(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    parts.next() == Some("Offset") && parts.next() == Some("Values") && parts.next().is_none()
}

fn is_separator(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    parts.next() == Some("------") && parts.next() == Some("------") && parts.next().is_none()
}

fn hex_value(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

struct ParseError {
    line: usize,
    expected: String,
}

enum Parsed {
    Flat(Vec<u8>),
    Pages(Vec<(String, Vec<u8>)>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Unknown,
    Linear,
    Pages,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Seek,
    Headers,
    BlankAfterPage,
    OffsetHeader,
    Separator,
    Data,
}

#[derive(Clone, Copy)]
struct Header {
    i2c: Option<u8>,
    i2c_line: usize,
    bank: bool,
    page: Option<u8>,
    page_line: usize,
}

impl Header {
    fn new() -> Self {
        Self {
            i2c: None,
            i2c_line: 0,
            bank: false,
            page: None,
            page_line: 0,
        }
    }
}

struct Parser<'a> {
    lines: Vec<(usize, &'a str)>,
    index: usize,
    form: Form,
    phase: Phase,
    header: Header,
    data: Vec<u8>,
    start: u32,
    saw_data: bool,
    first_data_line: usize,
    flat: Option<Vec<u8>>,
    pages: Vec<(String, Vec<u8>)>,
}

fn parse(text: &str) -> Result<Parsed, ParseError> {
    let mut parser = Parser {
        lines: text
            .split('\n')
            .enumerate()
            .map(|(index, line)| (index + 1, line.trim_end()))
            .collect(),
        index: 0,
        form: Form::Unknown,
        phase: Phase::Seek,
        header: Header::new(),
        data: Vec::new(),
        start: 0,
        saw_data: false,
        first_data_line: 0,
        flat: None,
        pages: Vec::new(),
    };
    parser.run()
}

impl<'a> Parser<'a> {
    fn run(&mut self) -> Result<Parsed, ParseError> {
        while let Some((line_no, line)) = self.next_line() {
            self.step(line_no, line)?;
        }
        if self.phase == Phase::Data {
            self.finish_block()?;
            self.phase = Phase::Seek;
        } else if self.phase != Phase::Seek {
            let line = self.lines.last().map(|(n, _)| *n).unwrap_or(1);
            return Err(self.error(line, "expected the hex dump to continue"));
        }
        match self.form {
            Form::Linear => self.flat.take().map(Parsed::Flat).ok_or_else(|| {
                self.error(1, "expected one linear hex dump starting at offset 0x0000")
            }),
            Form::Pages => {
                if self.pages.is_empty() {
                    return Err(self.error(1, "expected a per-page hex dump"));
                }
                Ok(Parsed::Pages(std::mem::take(&mut self.pages)))
            }
            Form::Unknown => Err(self.error(1, "expected an ethtool hex dump")),
        }
    }

    fn next_line(&mut self) -> Option<(usize, &'a str)> {
        let item = self.lines.get(self.index).copied();
        if item.is_some() {
            self.index += 1;
        }
        item
    }

    fn step(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        match self.phase {
            Phase::Seek => self.seek(line_no, line),
            Phase::Headers => self.header_line(line_no, line),
            Phase::BlankAfterPage => self.blank_after_page(line_no, line),
            Phase::OffsetHeader => self.offset_header(line_no, line),
            Phase::Separator => self.separator(line_no, line),
            Phase::Data => self.data_line(line_no, line),
        }
    }

    fn seek(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        if line.is_empty() {
            return Ok(());
        }
        if is_page_header(line) {
            if self.form == Form::Linear {
                return Err(self.mixed(line_no));
            }
            self.form = Form::Pages;
            self.header = Header::new();
            self.phase = Phase::Headers;
            return self.header_line(line_no, line);
        }
        if is_offset_header(line) {
            if self.form == Form::Pages {
                return Err(self.mixed(line_no));
            }
            self.form = Form::Linear;
            self.begin_dump();
            return Ok(());
        }
        Err(self.error(
            line_no,
            "expected an Offset/Values header, an I2C Address line, a Bank line, or a Page line",
        ))
    }

    fn header_line(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        if line.is_empty() {
            return Err(self.error(line_no, "expected a Page line"));
        }
        if let Some(rest) = line.strip_prefix("I2C Address:") {
            if self.header.i2c.is_some() || self.header.bank || self.header.page.is_some() {
                return Err(self.error(
                    line_no,
                    "expected the I2C Address line before Bank and Page",
                ));
            }
            let value = hex_value(rest)
                .ok_or_else(|| self.error(line_no, "expected an I2C address as hexadecimal"))?;
            if value != 0x50 && value != 0x51 {
                return Err(self.error(
                    line_no,
                    &format!("expected I2C address 0x50 or 0x51, found 0x{value:02x}"),
                ));
            }
            self.header.i2c = Some(value as u8);
            self.header.i2c_line = line_no;
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("Bank:") {
            if self.header.bank || self.header.page.is_some() {
                return Err(self.error(line_no, "expected the Bank line before Page"));
            }
            let value = hex_value(rest)
                .ok_or_else(|| self.error(line_no, "expected a bank as hexadecimal"))?;
            if value != 0 {
                return Err(self.error(line_no, &format!("expected bank 0, found 0x{value:x}")));
            }
            self.header.bank = true;
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("Page:") {
            if self.header.page.is_some() {
                return Err(self.error(line_no, "expected one Page line per block"));
            }
            let value = hex_value(rest)
                .ok_or_else(|| self.error(line_no, "expected a page number as hexadecimal"))?;
            if value > u32::from(u8::MAX) {
                return Err(self.error(line_no, "expected a page number from 0 to 255"));
            }
            self.header.page = Some(value as u8);
            self.header.page_line = line_no;
            self.phase = Phase::BlankAfterPage;
            return Ok(());
        }
        Err(self.error(
            line_no,
            "expected an I2C Address line, a Bank line, or a Page line",
        ))
    }

    fn blank_after_page(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        if line.is_empty() {
            self.phase = Phase::OffsetHeader;
            Ok(())
        } else {
            Err(self.error(line_no, "expected a blank line after Page"))
        }
    }

    fn offset_header(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        if is_offset_header(line) {
            self.begin_dump();
            Ok(())
        } else {
            Err(self.error(line_no, "expected an Offset/Values header"))
        }
    }

    fn separator(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        if is_separator(line) {
            self.phase = Phase::Data;
            self.data.clear();
            self.saw_data = false;
            Ok(())
        } else {
            Err(self.error(line_no, "expected the ------ separator under Offset/Values"))
        }
    }

    fn begin_dump(&mut self) {
        self.phase = Phase::Separator;
    }

    fn data_line(&mut self, line_no: usize, line: &str) -> Result<(), ParseError> {
        if line.is_empty() {
            self.finish_block()?;
            self.phase = Phase::Seek;
            self.header = Header::new();
            return Ok(());
        }
        if is_page_header(line) || is_offset_header(line) {
            return Err(self.mixed(line_no));
        }
        let (offset, bytes) = parse_data_line(line).map_err(|expected| ParseError {
            line: line_no,
            expected,
        })?;
        if !self.saw_data {
            if offset != 0 && offset != 0x80 {
                return Err(self.error(
                    line_no,
                    &format!(
                        "expected a block starting at offset 0x0000 or 0x0080, found 0x{offset:04x}"
                    ),
                ));
            }
            self.start = offset;
            self.first_data_line = line_no;
            self.saw_data = true;
        } else {
            let expected = self
                .start
                .checked_add(u32::try_from(self.data.len()).unwrap_or(u32::MAX))
                .ok_or_else(|| self.error(line_no, "expected a contiguous offset"))?;
            if offset != expected {
                return Err(self.error(
                    line_no,
                    &format!("expected contiguous offset 0x{expected:04x}, found 0x{offset:04x}"),
                ));
            }
        }
        self.data.extend(bytes);
        Ok(())
    }

    fn finish_block(&mut self) -> Result<(), ParseError> {
        if !self.saw_data || self.data.is_empty() {
            return Err(self.error(self.first_data_line.max(1), "expected two hex digits"));
        }
        let bytes = std::mem::take(&mut self.data);
        if self.form == Form::Linear {
            return self.finish_linear(bytes);
        }
        self.finish_page(bytes)
    }

    fn finish_linear(&mut self, bytes: Vec<u8>) -> Result<(), ParseError> {
        if self.start == 0x80 {
            return Err(self.error(
                self.first_data_line,
                "expected a Page header; a block at offset 0x0080 does not name its page",
            ));
        }
        if self.start != 0 {
            return Err(self.error(
                self.first_data_line,
                &format!(
                    "expected offset 0x0000, found 0x{start:04x}",
                    start = self.start
                ),
            ));
        }
        if self.flat.is_some() {
            return Err(self.mixed(self.first_data_line));
        }
        self.flat = Some(bytes);
        Ok(())
    }

    fn finish_page(&mut self, bytes: Vec<u8>) -> Result<(), ParseError> {
        // Every per-page block ethtool prints is one 128-byte page
        // (CMIS_PAGE_SIZE, SFF8636_PAGE_SIZE and SFF8079_PAGE_SIZE are 0x80).
        if bytes.len() != PAGE_BLOCK_LEN {
            return Err(self.error(
                self.first_data_line,
                &format!(
                    "expected a {PAGE_BLOCK_LEN}-byte page block, found {} bytes",
                    bytes.len()
                ),
            ));
        }
        let label = self.page_label()?;
        let label_line = if self.header.i2c.is_some() {
            self.header.i2c_line
        } else {
            self.header.page_line
        };
        if self.pages.iter().any(|(existing, _)| existing == &label) {
            return Err(self.error(
                label_line,
                &format!("expected a new page, found duplicate {label}"),
            ));
        }
        if let Some((first, _)) = self.pages.first() {
            if is_pair_label(first) != is_pair_label(&label) {
                return Err(self.error(
                    label_line,
                    "expected one address model, found mixed I2C and paged blocks",
                ));
            }
        }
        self.pages.push((label, bytes));
        Ok(())
    }

    fn page_label(&self) -> Result<String, ParseError> {
        if let Some(addr) = self.header.i2c {
            // ethtool prints `Page: 0x0` under every I2C Address line.
            if self.header.page != Some(0) {
                return Err(self.error(
                    self.header.page_line,
                    "expected Page: 0x0 under an I2C Address line",
                ));
            }
            if self.start != 0 {
                return Err(self.error(
                    self.first_data_line,
                    "expected offset 0x0000 for an I2C address block",
                ));
            }
            return Ok(if addr == 0x50 { "a0h" } else { "a2h" }.to_string());
        }
        let Some(page) = self.header.page else {
            return Err(self.error(self.first_data_line, "expected a Page line"));
        };
        if page == 0 && self.start == 0 {
            return Ok("lower".to_string());
        }
        if self.start == 0x80 {
            return Ok(format!("page-{page:02x}h"));
        }
        Err(self.error(
            self.first_data_line,
            &format!(
                "expected offset 0x0000 for lower memory or 0x0080 for an upper page, found 0x{start:04x}",
                start = self.start
            ),
        ))
    }

    fn mixed(&self, line: usize) -> ParseError {
        self.error(
            line,
            "expected one ethtool form; mixed linear and per-page hex dumps",
        )
    }

    fn error(&self, line: usize, expected: &str) -> ParseError {
        ParseError {
            line,
            expected: expected.to_string(),
        }
    }
}

/// The length of every per-page ethtool block.
const PAGE_BLOCK_LEN: usize = 128;

fn is_page_header(line: &str) -> bool {
    line.starts_with("I2C Address:") || line.starts_with("Bank:") || line.starts_with("Page:")
}

fn is_pair_label(label: &str) -> bool {
    label == "a0h" || label == "a2h"
}

fn parse_data_line(line: &str) -> Result<(u32, Vec<u8>), String> {
    let Some((offset_text, rest)) = line.split_once(':') else {
        return Err("expected an offset and hex bytes".to_string());
    };
    let Some(offset) = hex_value(offset_text) else {
        return Err("expected a hexadecimal offset".to_string());
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return Err("expected two hex digits".to_string());
    }
    let mut bytes = Vec::new();
    for token in rest.split_whitespace() {
        if token.len() != 2 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("expected two hex digits, found {token}"));
        }
        bytes.push(u8::from_str_radix(token, 16).expect("two hex digits"));
    }
    Ok((offset, bytes))
}
