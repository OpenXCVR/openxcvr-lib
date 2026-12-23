//! Detected capture layouts and caller-owned transports.
use super::{handle::Source, ErrorKind, OpenOptions, ReadRequest, Xcvr, XcvrError};
#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
use openxcvr_core::error::IoError;
#[cfg(target_os = "linux")]
use openxcvr_core::error::ModuleError;
use openxcvr_core::{transport::Transport, Family};
#[cfg(target_os = "linux")]
use openxcvr_transports::mst_vsc::{MstModule, MstSwitch, MstTarget};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
};

/// Borrowed bytes copied into an immutable capture source at open.
/// Labels match fixture suffixes: `lower`, `page-00h` through `page-ffh`,
/// `a0h`, and `a2h`. Missing pages and bytes beyond a supplied page are absent.
pub enum Bytes<'a> {
    /// Lower 128 bytes followed by 128-byte upper pages (BufTransport layout),
    /// or, for SFF-8472, A0h (256 bytes) followed by A2h (256 bytes).
    Flat(&'a [u8]),
    /// String-labelled page slices, without padding missing bytes. An `a0h`
    /// header that is not SFF-8472, or a `lower` header that is, is an
    /// invalid request.
    Pages(&'a [(&'a str, &'a [u8])]),
}

/// Open a caller's transport; opening reads only identifier and revision.
pub fn open_transport(
    transport: impl Transport + 'static,
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    super::handle::open_owned(Source::Transport(Box::new(transport)), options)
}

/// Open a flat image or labelled page set, copied into one in-memory source.
pub fn open_bytes(bytes: Bytes<'_>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let capture = match bytes {
        Bytes::Pages(parts) => {
            let mut pages = BTreeMap::new();
            for &(label, data) in parts {
                let key =
                    page_key(label).ok_or_else(|| invalid(label, "Unknown capture page label"))?;
                if pages.insert(key, data.to_vec()).is_some() {
                    return Err(invalid(label, "Duplicate capture page label"));
                }
            }
            if (pages.contains_key(&Page::A0) || pages.contains_key(&Page::A2))
                && pages
                    .keys()
                    .any(|p| matches!(p, Page::Lower | Page::Upper(_)))
            {
                return Err(invalid("pages", "Mixed paged and A0h/A2h layouts"));
            }
            // The identifier probe reads whichever of A0h or lower memory
            // holds the header (see `Capture::window`). Refuse a header whose
            // family uses the other address model instead of serving one
            // model's bytes as the other's. Short headers and unknown
            // identifiers are left to the open itself.
            for (key, expects_sfp) in [(Page::A0, true), (Page::Lower, false)] {
                let Some(header) = pages.get(&key) else {
                    continue;
                };
                if header_family(header).is_some_and(|f| (f == Family::Sff8472) != expects_sfp) {
                    return Err(invalid(
                        key.label(),
                        &format!(
                            "Identifier 0x{:02X} does not match the capture page label",
                            header[0]
                        ),
                    ));
                }
            }
            Capture::Pages(pages)
        }
        Bytes::Flat(image) => {
            // Keep the dense image in one allocation. Each request borrows
            // the window and byte extent it needs, without copying a page.
            let sfp = header_family(image) == Some(Family::Sff8472);
            let limit = if sfp { 2 * 256 } else { 257 * 128 };
            Capture::Flat {
                image: image[..image.len().min(limit)].to_vec(),
                sfp,
            }
        }
    };
    super::handle::open_owned(Source::Capture(capture), options)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
/// A logical memory window, distinct from a bus address or selector byte.
pub enum Page {
    /// CMIS or SFF-8636 lower memory (offsets 0–127).
    Lower,
    /// CMIS or SFF-8636 upper window (offsets 128–255).
    Upper(u8),
    /// SFF-8472 base address (A0h).
    A0,
    /// SFF-8472 diagnostic address (A2h), selector zero only.
    A2,
}

impl Page {
    /// Parse a canonical capture page label.
    pub fn from_label(label: &str) -> Option<Self> {
        page_key(label)
    }

    /// Canonical capture label (for example `page-11h`).
    pub fn label(self) -> String {
        match self {
            Self::Lower => "lower".into(),
            Self::Upper(p) => format!("page-{p:02x}h"),
            Self::A0 => "a0h".into(),
            Self::A2 => "a2h".into(),
        }
    }
}

/// Family named by a two-byte identifier header; `None` when the header is
/// short or the identifier is unknown.
fn header_family(header: &[u8]) -> Option<Family> {
    match header {
        [id, second, ..] => super::revision::family(*id, *second).ok(),
        _ => None,
    }
}

fn page_key(label: &str) -> Option<Page> {
    match label {
        "lower" => Some(Page::Lower),
        "a0h" => Some(Page::A0),
        "a2h" => Some(Page::A2),
        _ => {
            let hex = label.strip_prefix("page-")?.strip_suffix('h')?;
            (hex.len() == 2
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
            .then(|| u8::from_str_radix(hex, 16).ok().map(Page::Upper))
            .flatten()
        }
    }
}

pub(crate) enum Capture {
    Pages(BTreeMap<Page, Vec<u8>>),
    Flat { image: Vec<u8>, sfp: bool },
}

impl Capture {
    pub(crate) fn pages(&self) -> impl Iterator<Item = Page> + '_ {
        let (labelled, count, sfp) = match self {
            Self::Pages(pages) => (Some(pages), 0, false),
            Self::Flat { image, sfp } => (
                None,
                image.len().div_ceil(if *sfp { 256 } else { 128 }),
                *sfp,
            ),
        };
        labelled
            .into_iter()
            .flatten()
            .filter(|(_, bytes)| !bytes.is_empty())
            .map(|(&p, _)| p)
            .chain((0..count).map(move |index| match (sfp, index) {
                (true, 0) => Page::A0,
                (true, _) => Page::A2,
                (false, 0) => Page::Lower,
                (false, index) => Page::Upper((index - 1) as u8),
            }))
    }

    fn page(&self, key: Page) -> Option<&[u8]> {
        let (image, sfp) = match self {
            Self::Pages(pages) => return pages.get(&key).map(Vec::as_slice),
            Self::Flat { image, sfp } => (image, *sfp),
        };
        let (start, len) = match (sfp, key) {
            (true, Page::A0) => (0, 256),
            (true, Page::A2) => (256, 256),
            (false, Page::Lower) => (0, 128),
            (false, Page::Upper(page)) => (128 + usize::from(page) * 128, 128),
            _ => return None,
        };
        (start < image.len()).then(|| &image[start..(start + len).min(image.len())])
    }

    // Locate the captured prefix of a request using only page keys and lengths.
    fn window(&self, read: ReadRequest) -> Option<(&[u8], Range<usize>)> {
        if read.bank != 0 {
            return None;
        }
        let offset = usize::from(read.offset);
        let (key, start, limit) = match read.slave_addr {
            // The identifier probe uses 0x50 even for SFF-8472, matching
            // unified::detect. Subsequent SFP reads use the adapter's A0/A2.
            0x50 if self.page(Page::A0).is_some() => (Page::A0, offset, 256),
            0xa0 if read.page == 0 => (Page::A0, offset, 256),
            0xa2 if read.page == 0 => (Page::A2, offset, 256),
            0x50 if read.page == 0 && offset < 128 => (Page::Lower, offset, 128),
            0x50 if offset >= 128 => (Page::Upper(read.page), offset - 128, 128),
            _ => return None,
        };
        let end = start.checked_add(read.len)?;
        if end > limit {
            return None;
        }
        let page = self.page(key)?;
        let end = end.min(page.len());
        (start <= end).then_some((page, start..end))
    }

    pub(crate) fn supplies(&self, read: ReadRequest) -> bool {
        self.window(read)
            .is_some_and(|(_, prefix)| prefix.len() == read.len)
    }

    pub(crate) fn prefix(&self, read: ReadRequest) -> &[u8] {
        self.window(read)
            .map_or(&[], |(page, prefix)| &page[prefix])
    }
}

fn invalid(subject: impl AsRef<str>, detail: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidRequest,
        Some(subject.as_ref().into()),
        format!("{detail}: {}.", subject.as_ref()),
    )
}
pub(super) fn os_error(path: &Path, error: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        ErrorKind::Transport,
        Some(path.display().to_string()),
        format!("{}: {error}", path.display()),
    )
}
// Allow ample room for saved text dumps as well as dense binary captures.
const MAX_CAPTURE_BYTES: u64 = 2 * 1024 * 1024;

fn read_file(path: &Path) -> Result<Vec<u8>, XcvrError> {
    let not_regular = || os_error(path, "Expected a regular capture file");
    // Reject named pipes before opening; their blocking open needs a writer.
    if !fs::metadata(path).map_err(|e| os_error(path, e))?.is_file() {
        return Err(not_regular());
    }
    let mut open = File::options();
    open.read(true);
    #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Keep a FIFO substituted after the type check from blocking the open.
        open.custom_flags(libc::O_NONBLOCK);
    }
    let file = open.open(path).map_err(|e| os_error(path, e))?;
    let metadata = file.metadata().map_err(|e| os_error(path, e))?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    let too_large = || {
        invalid(
            path.display().to_string(),
            &format!("Capture file is too large (limit {MAX_CAPTURE_BYTES} bytes)"),
        )
    };
    if metadata.len() > MAX_CAPTURE_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    // Bound the actual read as well: the file can grow after metadata is read.
    file.take(MAX_CAPTURE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| os_error(path, e))?;
    if bytes.len() as u64 > MAX_CAPTURE_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

// (stem, label, pair layout) from exactly the fixture suffix grammar.
fn labelled(path: &Path) -> Option<(PathBuf, String, bool)> {
    let name = path.file_name()?.to_str()?.strip_suffix(".bin")?;
    let (stem, label) = name.rsplit_once('.')?;
    let key = page_key(label)?;
    Some((
        path.with_file_name(stem),
        label.into(),
        matches!(key, Page::A0 | Page::A2),
    ))
}

fn files(dir: &Path) -> Result<Vec<PathBuf>, XcvrError> {
    let mut result = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| os_error(dir, e))? {
        let entry = entry.map_err(|e| os_error(dir, e))?;
        if entry
            .file_type()
            .map_err(|e| os_error(&entry.path(), e))?
            .is_file()
        {
            result.push(entry.path());
        }
    }
    result.sort();
    Ok(result)
}

fn open_set(
    stem: &Path,
    pair: bool,
    siblings: &[PathBuf],
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    let mut owned = Vec::new();
    for path in siblings {
        if let Some((base, label, is_pair)) = labelled(path) {
            if base == stem && pair == is_pair {
                owned.push((label, read_file(path)?));
            }
        }
    }
    let pages = owned
        .iter()
        .map(|(label, data)| (label.as_str(), data.as_slice()))
        .collect::<Vec<_>>();
    open_bytes(Bytes::Pages(&pages), options)
}

fn open_unlabelled_with_path(
    path: &Path,
    bytes: &[u8],
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    if super::captures::is_ethtool_text(bytes) {
        super::captures::open_saved_ethtool(path, bytes, options)
    } else {
        open_bytes(Bytes::Flat(bytes), options)
    }
}

/// Internal in-memory entry point matching [`open_path`]'s unlabelled capture
/// dispatch (saved `ethtool -m` hex text or flat dense image), used by fuzz
/// targets to exercise the capture parser without filesystem I/O.
#[doc(hidden)]
pub fn open_unlabelled_bytes(bytes: &[u8], options: OpenOptions) -> Result<Xcvr, XcvrError> {
    open_unlabelled_with_path(Path::new("<memory>"), bytes, options)
}

fn open_unlabelled(path: &Path, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let bytes = read_file(path)?;
    open_unlabelled_with_path(path, &bytes, options)
}

/// Open one capture. The layout is detected, never passed:
///
/// - `<stem>.lower.bin` with its `page-NNh.bin` siblings, or the bare stem
/// - an `a0h` / `a2h` pair
/// - a directory holding exactly one capture (Markdown companions are ignored)
/// - a dense image: lower memory plus 128-byte upper pages, or, when bytes 0-1
///   are SFF-8472, A0h (`0..256`) followed by A2h (`256..512`)
/// - a dump of a kernel `eeprom` file, which is that same dense image
///   (`optoe_translate_offset`; a short `read` may stop on a 128-byte boundary)
/// - saved `ethtool -m` hex, when the first non-blank line is `Offset` /
///   `Values`, `I2C Address:`, `Bank:`, or `Page:`
///
/// A labelled file selects its whole sibling set. Any other existing file is
/// a dense image or ethtool text. A missing path can still name a stem.
/// Each capture file must be regular and no larger than 2 MiB. Files are
/// loaded once; queries thereafter read the in-memory capture.
pub fn open_path(path: impl AsRef<Path>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let supplied_path = path.as_ref();
    let absolute = if supplied_path.is_absolute() {
        supplied_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| os_error(supplied_path, e))?
            .join(supplied_path)
    };
    let path = absolute.as_path();
    let metadata = match std::fs::metadata(path) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(os_error(path, e)),
    };
    if metadata.as_ref().is_some_and(|m| m.is_dir()) {
        let siblings = files(path)?;
        // Distinct layouts of the same stem are distinct captures too.
        let mut captures = BTreeMap::new();
        for file in &siblings {
            if file.extension().is_some_and(|ext| ext == "md") {
                continue;
            }
            if let Some((stem, _, pair)) = labelled(file) {
                captures.insert((stem, Some(pair)), ());
            } else {
                captures.insert((file.clone(), None), ());
            }
        }
        if captures.len() != 1 {
            let names = captures
                .keys()
                .map(|(p, layout)| format!("{} ({layout:?})", p.display()))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(
                path.display().to_string(),
                &format!("Expected one capture, found {}: {names}", captures.len()),
            ));
        }
        let ((capture, layout), _) = captures.first_key_value().expect("one capture");
        return match layout {
            Some(pair) => open_set(capture, *pair, &siblings, options),
            None => open_unlabelled(capture, options),
        };
    }
    if let Some(metadata) = metadata {
        if !metadata.is_file() {
            return Err(os_error(path, "Expected a regular capture file"));
        }
        if let Some((stem, _, pair)) = labelled(path) {
            let dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            return open_set(&stem, pair, &files(dir)?, options);
        }
        return open_unlabelled(path, options);
    }
    // A missing filename can name the stem of any recognised sibling.
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let siblings = match files(dir) {
        Ok(files) => files,
        Err(_)
            if std::fs::metadata(dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Err(invalid(
                path.display().to_string(),
                "Capture path does not exist",
            ))
        }
        Err(e) => return Err(e),
    };
    let layouts = siblings
        .iter()
        .filter_map(|p| labelled(p))
        .filter(|(base, _, _)| base == path)
        .map(|(_, _, pair)| pair)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    match layouts.as_slice() {
        [pair] => open_set(path, *pair, &siblings, options),
        [] => Err(invalid(
            path.display().to_string(),
            "Capture path does not exist",
        )),
        _ => Err(invalid(
            path.display().to_string(),
            "Multiple capture layouts for stem",
        )),
    }
}

/// Linux I2C source: `open_i2c(3, options)` opens `/dev/i2c-3`, while
/// `open_i2c("/dev/i2c-custom", options)` uses that path unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum I2cSource {
    /// Linux adapter number, expanded to `/dev/i2c-<number>`.
    Bus(u32),
    /// Caller-supplied device path, without canonicalization or rewriting.
    Device(PathBuf),
}
impl From<u32> for I2cSource {
    fn from(bus: u32) -> Self {
        Self::Bus(bus)
    }
}
impl From<PathBuf> for I2cSource {
    fn from(path: PathBuf) -> Self {
        Self::Device(path)
    }
}
impl From<&Path> for I2cSource {
    fn from(path: &Path) -> Self {
        Self::Device(path.into())
    }
}
impl From<&str> for I2cSource {
    fn from(path: &str) -> Self {
        Self::Device(path.into())
    }
}
impl From<String> for I2cSource {
    fn from(path: String) -> Self {
        Self::Device(path.into())
    }
}

/// Open a Linux i2c-dev bus by number or device path, using paged memory
/// over `I2cDevBus`. Opening and queries read only, except for the bank/page
/// selections needed to reach an upper page. No data writes are exposed.
/// For SFF-8636, set `acknowledge_startup_interrupt` to allow the single status
/// read that may acknowledge startup. If the module is still starting, opening
/// returns [`ErrorKind::NotReady`] and no handle. Unknown revisions require
/// `assume_nearest_revision` independently of the acknowledgment option.
/// On non-Linux platforms, and on builds without the `linux-i2c` feature,
/// this returns [`ErrorKind::Unsupported`].
pub fn open_i2c(bus: impl Into<I2cSource>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
    {
        open_i2c_bus(i2c_device(bus.into())?, options)
    }
    #[cfg(not(all(target_os = "linux", feature = "linux-i2c")))]
    {
        let _ = (bus, options);
        Err(unavailable("open_i2c"))
    }
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
fn i2c_device(bus: I2cSource) -> Result<openxcvr_transports::i2cdev::I2cDevBus, XcvrError> {
    let path = match bus {
        I2cSource::Bus(number) => PathBuf::from(format!("/dev/i2c-{number}")),
        I2cSource::Device(path) => path,
    };
    openxcvr_transports::i2cdev::I2cDevBus::open(&path)
        .map_err(|e| live_error(&path.display().to_string(), e))
}

/// Open a separately owned I2C transport for explicit caller reads and writes.
/// Layout discovery has the same revision and startup interrupt rules as
/// [`open_i2c`]. This is not a transport borrowed from a unified handle.
/// Available on Linux with the `linux-i2c` feature.
#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
pub fn open_i2c_transport(
    bus: impl Into<I2cSource>,
    options: OpenOptions,
) -> Result<impl Transport, XcvrError> {
    let mut timing = i2c_timing();
    // Keep the single-byte write granularity. Budget one transfer and settle
    // per byte in the largest address space; the normal handle and discovery
    // retain their original single-window deadline.
    timing.timeout *= u32::from(u8::MAX) + 1;
    discover_i2c_memory(i2c_device(bus.into())?, options, timing).map(|(memory, _)| memory)
}

/// Open a separately owned kernel EEPROM transport for explicit caller reads
/// and writes. Writes still require the kernel's permission on the same file.
/// No module revision is detected and no startup status read is performed.
#[cfg(target_os = "linux")]
pub fn open_eeprom_transport(
    path: impl AsRef<Path>,
    _options: OpenOptions,
) -> Result<impl Transport, XcvrError> {
    let path = path.as_ref();
    openxcvr_transports::eeprom_file::EepromFile::open(path).map_err(|e| os_error(path, e))
}

/// Open a live Linux kernel `eeprom` file. Its flat map exposes bank 0 only
/// (32896 bytes for paged CMIS/QSFP, 512 bytes for SFP). The file is opened
/// read-only. Revision options match [`open_transport`].
/// This open does not use i2c-dev or libc. On non-Linux platforms it returns
/// [`ErrorKind::Unsupported`].
pub fn open_eeprom(path: impl AsRef<Path>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(target_os = "linux")]
    {
        let path = path.as_ref();
        open_eeprom_source(
            path,
            openxcvr_transports::eeprom_file::EepromFile::open_read_only(path),
            options,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, options);
        Err(unavailable("open_eeprom"))
    }
}

#[cfg(target_os = "linux")]
pub(super) fn open_eeprom_source(
    path: &Path,
    source: Result<openxcvr_transports::eeprom_file::EepromFile, ModuleError>,
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    let source = source.map_err(|e| os_error(path, &e).with_transport_cause(&e, None))?;
    super::handle::open_owned(Source::Device(Box::new(source)), options)
}

/// Open cage `module` (counted from zero) of an NVIDIA Spectrum switch through the
/// per-page files of its `sx_core` driver, where no CPU i2c bus reaches the module.
/// The files expose bank 0 only and are opened read-only. The switch firmware keeps
/// managing the module, so state can change between queries.
/// Revision options match [`open_transport`]. This open does not use i2c-dev or
/// libc. On non-Linux platforms it returns [`ErrorKind::Unsupported`].
pub fn open_sx_core(module: u16, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(target_os = "linux")]
    {
        let source = openxcvr_transports::sx_core::SxCoreEeprom::open_read_only(module)
            .map_err(|e| sx_core_error(module, &e).with_transport_cause(&e, None))?;
        super::handle::open_owned(Source::Device(Box::new(source)), options)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (module, options);
        Err(unavailable("open_sx_core"))
    }
}

/// Open a separately owned `sx_core` transport for explicit caller reads and writes.
/// Writes to page selection and to the bytes the switch firmware owns are refused;
/// see [`openxcvr_transports::sx_core`]. Other writes need the driver's file
/// permission. No module revision is detected and nothing is read.
#[cfg(target_os = "linux")]
pub fn open_sx_core_transport(module: u16) -> Result<impl Transport, XcvrError> {
    openxcvr_transports::sx_core::SxCoreEeprom::open(module).map_err(|e| sx_core_error(module, &e))
}

#[cfg(target_os = "linux")]
fn sx_core_error(module: u16, error: &ModuleError) -> XcvrError {
    let root = openxcvr_transports::sx_core::SX_CORE_ROOT;
    os_error(Path::new(&format!("{root}/module{module}")), error)
}

/// Open one module behind an NVIDIA Spectrum switch ASIC, through the ASIC's own register
/// mailbox on its `/dev/mst/*_pciconf*` device. No `sx_core` driver is involved and banked
/// pages are reachable. `device` may be omitted when the switch has exactly one ASIC;
/// [`read_mst_switch`] lists its cages.
/// The handle never writes and takes no lock. The switch firmware keeps managing the
/// module, so state can change between queries. Revision options match [`open_transport`].
#[cfg(target_os = "linux")]
pub fn open_mst(
    device: Option<&Path>,
    target: MstTarget,
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    let source = MstModule::open_read_only(device, target).map_err(|e| mst_error(target, e))?;
    super::handle::open_owned(Source::Device(Box::new(source)), options)
}

/// Open a separately owned transport to the same modules as [`open_mst`], for explicit
/// caller transfers. Unless `writable`, it refuses every write and takes no lock. Only one
/// OpenXCVR process may hold a module open for writing; see
/// [`openxcvr_transports::mst_vsc`] for what that does and does not exclude. No module
/// revision is detected and module memory is not read.
#[cfg(target_os = "linux")]
pub fn open_mst_transport(
    device: Option<&Path>,
    target: MstTarget,
    writable: bool,
) -> Result<impl Transport, XcvrError> {
    if writable {
        MstModule::open(device, target)
    } else {
        MstModule::open_read_only(device, target)
    }
    .map_err(|e| mst_error(target, e))
}

/// Read what a Spectrum switch ASIC reports about itself and its cages. No module memory
/// is accessed. `device` may be omitted when the switch has exactly one ASIC.
#[cfg(target_os = "linux")]
pub fn read_mst_switch(device: Option<&Path>) -> Result<MstSwitch, XcvrError> {
    MstSwitch::read(device).map_err(|e| live_error("mst", e))
}

#[cfg(target_os = "linux")]
fn mst_error(target: MstTarget, error: openxcvr_transports::Error) -> XcvrError {
    let subject = match target {
        MstTarget::Cage(cage) => format!("cage {cage}"),
        MstTarget::Module { slot, module } => format!("module {slot}/{module}"),
    };
    live_error(&subject, error)
}

/// Open OpenXCVR kernel-module port N via `/sys/class/xcvr/xcvr<N>/eeprom`.
/// Like [`open_eeprom`], the kernel's flat map reaches bank 0 only; no file
/// writes occur. With the `linux-i2c` feature, an absent port is a transport
/// error naming port and path.
/// On a supporting kernel, a validated read-only `/dev/xcvr<N>` companion
/// permits only the passive `cmis_revision` field for an exact CMIS binding.
/// Ordinary EEPROM queries do not require this companion.
/// On non-Linux platforms, and on builds without the `linux-i2c` feature,
/// this returns [`ErrorKind::Unsupported`].
pub fn open_kmod(port: u32, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
    {
        super::kmod::open(port, options)
    }
    #[cfg(not(all(target_os = "linux", feature = "linux-i2c")))]
    {
        let _ = (port, options);
        Err(unavailable("open_kmod"))
    }
}

#[cfg(not(target_os = "linux"))]
fn unavailable(call: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::Unsupported,
        Some(call.into()),
        format!("{call} is Linux-only."),
    )
}

#[cfg(all(target_os = "linux", not(feature = "linux-i2c")))]
fn unavailable(call: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::Unsupported,
        Some(call.into()),
        format!("{call} requires the linux-i2c feature."),
    )
}

#[cfg(target_os = "linux")]
fn live_error(subject: &str, error: openxcvr_transports::Error) -> XcvrError {
    XcvrError::new(
        match error.kind {
            openxcvr_transports::ErrorKind::Unsupported => ErrorKind::Unsupported,
            openxcvr_transports::ErrorKind::Invalid => ErrorKind::InvalidRequest,
            _ => ErrorKind::Transport,
        },
        Some(subject.into()),
        format!("{subject}: {error}"),
    )
    .with_transport_source(error)
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
fn i2c_timing() -> openxcvr_transports::paged::Timing {
    use openxcvr_core::transports::linux_i2c::{PAGE_SELECT_HOLD, TBUF_STANDARD};
    use std::time::Duration;
    // CMIS 5.3 § 10.2.2 Table 10-4: tBPC = 10 ms. SFF-8472 Rev 12.5a
    // §§ 4.3, 10.3 specify A2h page selection and a momentary wait, but no
    // numeric page-change time (§ 4.1 delegates hardware timing); use tBPC for A2h too,
    // not a claimed SFF-8472 limit. Explicit caller writes use the minimal
    // byte unit and the CMIS 5.3 Table B-4 max tWR of 80 ms.
    // Deadline budget = tBPC + tWR + tBUF: selection hold plus a full NV
    // write-cycle allowance for transfer/host overhead and bus-free time.
    // This is a conservative host budget, not a spec-mandated READ maximum;
    // i2c-dev's synchronous ioctl cannot be preempted by this deadline.
    let write_settle = Duration::from_millis(80);
    openxcvr_transports::paged::Timing {
        write_block: 1,
        write_settle,
        select_settle: PAGE_SELECT_HOLD,
        timeout: PAGE_SELECT_HOLD + write_settle + TBUF_STANDARD,
    }
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
fn open_i2c_bus(
    bus: impl openxcvr_transports::bus::I2cBus + 'static,
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    use openxcvr_transports::paged::Layout;

    let (memory, discovered) = discover_i2c_memory(bus, options, i2c_timing())?;
    // Discovery established the standard. Do not probe again or retain
    // acknowledgment permission on this handle.
    Ok(Xcvr {
        source: Some(Source::Device(Box::new(I2cMemory(memory)))),
        standard: discovered.standard,
        flat_memory: match discovered.layout {
            Layout::Cmis { flat } | Layout::Sff8636 { flat } => Some(flat),
            Layout::Sff8472 { .. } => None,
        },
        kmod_revision: None,
    })
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
fn discover_i2c_memory<B: openxcvr_transports::bus::I2cBus>(
    mut bus: B,
    options: OpenOptions,
    timing: openxcvr_transports::paged::Timing,
) -> Result<
    (
        openxcvr_transports::paged::Memory<B>,
        crate::live::Discovered,
    ),
    XcvrError,
> {
    use crate::live::{discover_layout_with_options, DiscoveryCause, DiscoveryError};
    use openxcvr_transports::paged::Memory;
    use std::time::Instant;

    let open = || {
        let discovered =
            discover_layout_with_options(&mut bus, Instant::now() + i2c_timing().timeout, options)?;
        let memory =
            Memory::new(bus, discovered.layout, timing).map_err(|source| DiscoveryError {
                cause: DiscoveryCause::Bus {
                    subject: "open_i2c",
                    source,
                },
                ack_read_issued: discovered.ack_read_issued,
            })?;
        Ok((memory, discovered))
    };
    open().map_err(|error: DiscoveryError| {
        let mapped = match error.cause {
            DiscoveryCause::Bus { subject, source } => live_error(subject, source),
            DiscoveryCause::Rejected(error) => error,
        };
        if error.ack_read_issued {
            mapped.append_message(" The startup interrupt acknowledgment may have occurred.")
        } else {
            mapped
        }
    })
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
struct I2cMemory<B>(openxcvr_transports::paged::Memory<B>);
#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
impl<B: openxcvr_transports::bus::I2cBus> Transport for I2cMemory<B> {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        let result = openxcvr_transports::bus::Address7::from_legacy(slave)
            .and_then(|a| self.0.read_memory(a.get(), page, bank, offset, out));
        result.map_err(|e| ModuleError::Io(IoError::with_source(e.to_string(), e)))
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        Err(ModuleError::Io("open_i2c handle is read-only".into()))
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        self.read(0x50, 0, 0, 0, &mut [0])
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod platform_tests {
    use super::*;
    #[test]
    fn live_opens_are_linux_only() {
        for (call, result) in [
            ("open_i2c", open_i2c(0, OpenOptions::default())),
            ("open_eeprom", open_eeprom("eeprom", OpenOptions::default())),
            ("open_kmod", open_kmod(0, OpenOptions::default())),
            ("open_sx_core", open_sx_core(0, OpenOptions::default())),
        ] {
            let e = result.err().expect("Linux-only open");
            assert_eq!(e.kind(), ErrorKind::Unsupported);
            assert!(e.message().contains(call));
            assert!(e.message().contains("Linux-only"));
        }
    }
}

/// Linux without `linux-i2c`: i2c-dev and the kernel ioctl companion are not
/// linked, while a kernel eeprom file still opens.
#[cfg(all(test, target_os = "linux", not(feature = "linux-i2c")))]
mod linux_i2c_opt_out_tests {
    use super::*;

    #[test]
    fn open_i2c_and_open_kmod_are_unsupported_without_linux_i2c() {
        for (call, result) in [
            ("open_i2c", open_i2c(0, OpenOptions::default())),
            ("open_kmod", open_kmod(0, OpenOptions::default())),
        ] {
            let e = result.err().expect("feature-gated open");
            assert_eq!(e.kind(), ErrorKind::Unsupported);
            assert_eq!(e.subject(), Some(call));
            assert!(e.message().contains(call), "{e}");
            assert!(e.message().contains("linux-i2c"), "{e}");
        }
    }

    #[test]
    fn open_eeprom_is_not_stubbed_without_linux_i2c() {
        let e = match open_eeprom(
            "/tmp/openxcvr-task56-no-such-eeprom",
            OpenOptions::default(),
        ) {
            Err(error) => error,
            Ok(_) => panic!("missing eeprom opened"),
        };
        assert_eq!(e.kind(), ErrorKind::Transport);
        assert!(!e.message().contains("linux-i2c"), "{e}");
    }
}

#[cfg(all(test, target_os = "linux", feature = "linux-i2c"))]
mod live_tests {
    use super::*;
    use openxcvr_transports::{
        bus::{Address7, I2cBus, Limits},
        Result as BusResult,
    };
    use std::{cell::RefCell, rc::Rc, time::Instant};

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name)
    }
    fn cmis() -> PathBuf {
        fixture("cmis/fboss-cmis-4-0-osfp-2x400g-dr4")
    }
    fn paged(stem: &Path) -> Vec<u8> {
        // Kernel ABI: lower at 0; upper N at 128 + N*128 (bank 0).
        let mut image = vec![0; 32896];
        image[..128].copy_from_slice(&std::fs::read(stem.with_extension("lower.bin")).unwrap());
        for n in 0..=255 {
            let page = stem.with_extension(format!("page-{n:02x}h.bin"));
            if page.exists() {
                image[128 + n * 128..256 + n * 128].copy_from_slice(&std::fs::read(page).unwrap());
            }
        }
        image
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Transfer {
        Read(ReadRequest),
        Write(ReadRequest),
    }
    type Transfers = Rc<RefCell<Vec<Transfer>>>;
    struct Script {
        image: Vec<u8>,
        page: u8,
        bank: u8,
        transfers: Transfers,
        fail_at: Option<u8>,
        max_write: usize,
    }
    impl Script {
        fn new(image: Vec<u8>) -> (Self, Transfers) {
            let transfers = Rc::default();
            (
                Self {
                    image,
                    page: 0,
                    bank: 0,
                    transfers: Rc::clone(&transfers),
                    fail_at: None,
                    max_write: 256,
                },
                transfers,
            )
        }
    }
    impl I2cBus for Script {
        fn limits(&self) -> Limits {
            Limits {
                write: self.max_write,
                read: 256,
                prefix: 1,
            }
        }
        fn write(&mut self, addr: Address7, bytes: &[u8], _: Instant) -> BusResult<()> {
            let (bank, page) = match *bytes {
                [126, bank, page] => (bank, page),
                [127, page] => (0, page),
                _ => (self.bank, self.page),
            };
            self.transfers
                .borrow_mut()
                .push(Transfer::Write(ReadRequest {
                    slave_addr: addr.get(),
                    page,
                    bank,
                    offset: bytes[0],
                    len: bytes.len() - 1,
                }));
            assert_eq!(addr.get(), 0x50);
            assert!(
                matches!(bytes, [126, 0, _] | [127, _]),
                "unexpected data write: {bytes:?}"
            );
            self.page = page;
            self.bank = bank;
            Ok(())
        }
        fn write_read(
            &mut self,
            addr: Address7,
            prefix: &[u8],
            out: &mut [u8],
            _: Instant,
        ) -> BusResult<()> {
            let offset = prefix[0];
            self.transfers
                .borrow_mut()
                .push(Transfer::Read(ReadRequest {
                    slave_addr: addr.get(),
                    page: self.page,
                    bank: self.bank,
                    offset,
                    len: out.len(),
                }));
            assert_eq!(addr.get(), 0x50);
            assert_eq!(prefix.len(), 1);
            if self.fail_at == Some(offset) {
                return Err(openxcvr_transports::Error::new(
                    openxcvr_transports::ErrorKind::Io,
                    "scripted transfer failure",
                ));
            }
            let at = usize::from(offset);
            let start = if at < 128 {
                at
            } else {
                at + usize::from(self.page) * 128
            };
            out.copy_from_slice(&self.image[start..start + out.len()]);
            Ok(())
        }
    }

    fn at(page: u8, offset: u8, len: usize) -> ReadRequest {
        ReadRequest {
            slave_addr: 0x50,
            page,
            bank: 0,
            offset,
            len,
        }
    }

    fn read(offset: u8, len: usize) -> Transfer {
        Transfer::Read(at(0, offset, len))
    }

    // Exact transfer lists also reject widened reads that cover byte 2 or
    // SFF-8636 bytes 3–21, duplicate identifier probes, retries and writes.
    fn assert_prefix_only(transfers: &Transfers) {
        assert_eq!(*transfers.borrow(), [read(0, 2)]);
    }

    fn assert_status_once(transfers: &Transfers) {
        assert_eq!(*transfers.borrow(), [read(0, 2), read(2, 1)]);
    }

    fn sff8636(compliance: u8, status: u8) -> Vec<u8> {
        let mut image = paged(&fixture("sff-8636/finisar-ftlc9551repm-100g-sr4"));
        image[1] = compliance;
        image[2] = status;
        image
    }

    const MAY_HAVE_ACKNOWLEDGED: &str = "startup interrupt acknowledgment may have occurred";

    #[test]
    fn scripted_i2c_identity_matches_capture_and_only_selects_once() {
        let (bus, transfers) = Script::new(paged(&cmis()));
        let mut h = open_i2c_bus(bus, OpenOptions::default()).unwrap();
        assert_status_once(&transfers);
        transfers.borrow_mut().clear();
        let mut saved = open_path(cmis(), OpenOptions::default()).unwrap();
        assert_eq!(h.standard(), saved.standard());
        assert_eq!(h.identity().unwrap(), saved.identity().unwrap());
        h.identity().unwrap();
        let writes = transfers
            .borrow()
            .iter()
            .filter_map(|transfer| match transfer {
                Transfer::Write(request) => Some(*request),
                Transfer::Read(_) => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(writes, [at(0, 126, 2)]);
    }

    #[test]
    fn unbound_device_refuses_underneath_before_any_bus_transfer() {
        use openxcvr_transports::paged::{Layout, Memory};
        let image = paged(&cmis());
        let (bus, transfers) = Script::new(image.clone());
        let mut dev = open_i2c_bus(bus, OpenOptions::default()).unwrap();
        assert_eq!(dev.standard().reported_revision, 0x40);
        assert_status_once(&transfers);
        transfers.borrow_mut().clear();
        let denied = ErrorKind::InvalidRequest;
        for name in ["cmis_revision", "temp_mon_value", "module_temp_max"] {
            assert_eq!(dev.field(name, None).unwrap_err().kind(), denied);
            assert_eq!(dev.field_clearing(name, None).unwrap_err().kind(), denied);
        }
        assert_eq!(
            dev.field_clearing("module_state_changed_flag", None)
                .unwrap_err()
                .kind(),
            denied
        );
        for page in [Page::Lower, Page::Upper(0)] {
            assert_eq!(dev.raw_page(0, page).unwrap_err().kind(), denied);
            assert_eq!(dev.raw_page_clearing(0, page).unwrap_err().kind(), denied);
        }
        assert_eq!(dev.family_pages().unwrap_err().kind(), denied);
        assert_eq!(dev.family_pages_clearing().unwrap_err().kind(), denied);
        assert_eq!(dev.family().err().unwrap().kind(), denied);
        assert!(transfers.borrow().is_empty(), "no transfers after open");

        // Same bytes and bus, but now the caller supplied the transport. This
        // distinguishes the owner refusal from a nonexistent field or bad data.
        let (bus, transfers) = Script::new(image.clone());
        let mem = Memory::new(bus, Layout::Cmis { flat: false }, i2c_timing()).unwrap();
        let mut caller = open_transport(I2cMemory(mem), OpenOptions::default()).unwrap();
        transfers.borrow_mut().clear();
        let temp = caller.field("temp_mon_value", None).unwrap();
        assert_eq!(temp.raw, [0x31, 0x09]);
        assert_eq!(
            temp.value,
            super::super::underneath::FieldData::Scaled(49.03515625)
        );
        assert_eq!(*transfers.borrow(), [read(1, 1), read(14, 2)]);
        let limit = caller.field("module_temp_max", None).unwrap();
        assert_eq!(limit.raw, [image[256 + 146 - 128]]);
        assert!(transfers.borrow().contains(&Transfer::Write(at(1, 126, 2))));
    }

    #[test]
    fn scripted_i2c_cmis_reported_and_assumed_revisions() {
        use openxcvr_core::Rev;
        let strict = OpenOptions::default();
        let opted = strict.with_assume_nearest_revision(true);
        for revision in [0x30, 0x31, 0x55, 0x60, 0x00] {
            let mut image = paged(&cmis());
            image[1] = revision;
            let options = if revision == 0x30 { strict } else { opted };
            if options.assume_nearest_revision {
                let (bus, transfers) = Script::new(image.clone());
                let error = open_i2c_bus(bus, strict).err().unwrap();
                assert_eq!(error.kind(), ErrorKind::UnknownRevision);
                assert!(error.message().contains("assume_nearest_revision"));
                assert!(!error.message().contains(MAY_HAVE_ACKNOWLEDGED));
                assert_prefix_only(&transfers);
            }
            let (bus, transfers) = Script::new(image.clone());
            let mut handle = open_i2c_bus(bus, options).unwrap();
            assert_status_once(&transfers);
            let mut saved = open_bytes(Bytes::Flat(&image), options).unwrap();
            assert_eq!(handle.standard(), saved.standard());
            assert_eq!(handle.standard().reported_revision, revision);
            assert_eq!(handle.standard().assumed, revision != 0x30);
            if matches!(revision, 0x30 | 0x31) {
                assert_eq!(handle.standard().decoded_revision, Rev::CMIS_3_0);
            }
            assert_eq!(handle.identity().unwrap(), saved.identity().unwrap());
        }
    }

    #[test]
    fn sff8636_refusal_precedes_revision_decision_until_acknowledgment_is_enabled() {
        let strict = OpenOptions::default();
        let acknowledge = strict.with_acknowledge_startup_interrupt(true);
        let assume = strict.with_assume_nearest_revision(true);
        for (compliance, options, expected) in [
            (0x0a, strict, ErrorKind::StateChangingRead),
            (0xff, strict, ErrorKind::StateChangingRead),
            (0xff, assume, ErrorKind::StateChangingRead),
            (0xff, acknowledge, ErrorKind::UnknownRevision),
        ] {
            let (bus, transfers) = Script::new(sff8636(compliance, 0));
            let error = open_i2c_bus(bus, options).err().unwrap();
            assert_eq!(error.kind(), expected);
            let option_name = if expected == ErrorKind::StateChangingRead {
                "acknowledge_startup_interrupt"
            } else {
                "assume_nearest_revision"
            };
            assert!(error.message().contains(option_name), "{error}");
            assert!(!error.message().contains(MAY_HAVE_ACKNOWLEDGED), "{error}");
            assert_prefix_only(&transfers);
        }
        let (bus, transfers) = Script::new(sff8636(0xff, 0));
        let handle = open_i2c_bus(bus, assume.with_acknowledge_startup_interrupt(true)).unwrap();
        assert_status_once(&transfers);
        assert_eq!(handle.standard().reported_revision, 0xff);
        assert_eq!(
            handle.standard().decoded_revision,
            openxcvr_core::Rev::SFF8636_2_12
        );
        assert!(handle.standard().assumed);
    }

    #[test]
    fn sff8636_reads_the_status_byte_once_for_every_supported_compliance_code() {
        use openxcvr_core::Rev;
        let codes = [0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a];
        let revisions = Rev::known_for(Family::Sff8636);
        assert_eq!(codes.len(), revisions.len());
        let options = OpenOptions::default().with_acknowledge_startup_interrupt(true);
        for (code, &revision) in codes.into_iter().zip(revisions) {
            let (bus, transfers) = Script::new(sff8636(code, 0));
            let handle = open_i2c_bus(bus, options).unwrap();
            assert_eq!(handle.standard().decoded_revision, revision);
            assert_eq!(handle.standard().reported_revision, code);
            assert!(!handle.standard().assumed);
            assert_status_once(&transfers);
        }
    }

    #[test]
    fn sff8636_open_errors_distinguish_when_acknowledgment_may_have_occurred() {
        use openxcvr_transports::{Error as BusError, ErrorKind as BusErrorKind};
        let options = OpenOptions::default().with_acknowledge_startup_interrupt(true);
        for (fail_at, max_write, status, expected, cause) in [
            (
                Some(0),
                256,
                0,
                ErrorKind::Transport,
                Some((BusErrorKind::Io, "scripted transfer failure")),
            ),
            (
                Some(2),
                256,
                0,
                ErrorKind::Transport,
                Some((BusErrorKind::Io, "scripted transfer failure")),
            ),
            (
                None,
                1,
                0,
                ErrorKind::InvalidRequest,
                Some((BusErrorKind::Invalid, "invalid memory timing or bus limits")),
            ),
            (None, 256, 1, ErrorKind::NotReady, None),
        ] {
            let (mut bus, transfers) = Script::new(sff8636(0x0a, status));
            bus.fail_at = fail_at;
            bus.max_write = max_write;
            let error = open_i2c_bus(bus, options)
                .err()
                .expect("failed open must not return a handle");
            assert_eq!(error.kind(), expected);
            if let Some((kind, detail)) = cause {
                use std::error::Error;
                let provenance = error.transport_detail().unwrap();
                assert_eq!(provenance.kind, kind);
                assert!(!provenance.write_may_have_applied);
                let source = error.source().unwrap().downcast_ref::<BusError>().unwrap();
                assert_eq!(crate::classify::transport_failure(&error), Some(source));
                assert_eq!(source.kind, kind);
                assert_eq!(source.detail, detail);
                assert!(error.message().contains(detail));
            } else {
                assert_eq!(expected.as_str(), "not_ready");
                assert!(error.transport_detail().is_none());
                assert!(error.message().contains("Data_Not_Ready"));
            }
            if fail_at == Some(0) {
                assert_prefix_only(&transfers);
                assert!(!error.message().contains(MAY_HAVE_ACKNOWLEDGED));
            } else {
                assert_status_once(&transfers);
                assert!(error.message().contains(MAY_HAVE_ACKNOWLEDGED), "{error}");
            }
        }
    }

    #[test]
    fn sff8636_flat_mem_controls_paging_and_acknowledgment_does_not_outlive_open() {
        let options = OpenOptions::default().with_acknowledge_startup_interrupt(true);
        for flat in [false, true] {
            let (bus, transfers) = Script::new(sff8636(0x0a, if flat { 4 } else { 0 }));
            let mut handle = open_i2c_bus(bus, options).unwrap();
            assert_status_once(&transfers);
            transfers.borrow_mut().clear();
            assert_eq!(handle.flat_memory, Some(flat));
            handle.identity().unwrap();
            // The health path needs page-03h thresholds on a paged SFF-8636
            // module and must use the layout fact rather than reread byte 2.
            let health = handle.health();
            if flat {
                assert!(health.is_err());
                assert!(!health
                    .unwrap_err()
                    .message()
                    .contains(MAY_HAVE_ACKNOWLEDGED));
            } else {
                health.unwrap();
            }
            let transfer_count = transfers.borrow().len();
            let refusal = handle.field_clearing("data_not_ready", None).unwrap_err();
            assert_eq!(refusal.kind(), ErrorKind::InvalidRequest);
            assert!(!refusal.message().contains(MAY_HAVE_ACKNOWLEDGED));
            let observed = transfers.borrow();
            assert_eq!(observed.len(), transfer_count);
            assert!(
                observed.iter().all(|t| match t {
                    Transfer::Read(r) =>
                        !(usize::from(r.offset)..usize::from(r.offset) + r.len).contains(&2),
                    Transfer::Write(_) => true,
                }),
                "{observed:?}"
            );
            if flat {
                assert!(
                    observed.iter().all(|t| match t {
                        Transfer::Read(r) | Transfer::Write(r) => r.page == 0,
                    }),
                    "{observed:?}"
                );
            } else {
                assert!(
                    observed.contains(&Transfer::Write(at(3, 127, 1))),
                    "{observed:?}"
                );
            }
        }
    }

    #[test]
    fn acknowledgment_option_does_not_change_newer_cmis_or_sff8472_opens() {
        let strict = OpenOptions::default();
        for (report, byte64, expected) in [
            (0x40, None, vec![read(0, 2), read(2, 1)]),
            (0x53, None, vec![read(0, 2), read(2, 1)]),
            (0x54, None, vec![read(0, 2), read(2, 1)]),
            (0x0a, Some(0x20), vec![read(0, 2), read(64, 1), read(94, 1)]),
        ] {
            let mut standards = vec![];
            for options in [strict, strict.with_acknowledge_startup_interrupt(true)] {
                let mut image = paged(&cmis());
                if let Some(byte64) = byte64 {
                    image[0] = 0x03;
                    image[64] = byte64;
                    image[94] = report;
                } else {
                    image[1] = report;
                }
                let (bus, transfers) = Script::new(image);
                let handle = open_i2c_bus(bus, options).unwrap();
                assert_eq!(*transfers.borrow(), expected);
                assert_eq!(handle.standard().reported_revision, report);
                standards.push(handle.standard());
            }
            assert_eq!(standards[0], standards[1]);
        }
    }
}

#[cfg(test)]
mod dense_sfp_tests {
    use super::{OpenOptions, ReadRequest, Source};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "openxcvr-dense-sfp-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn flat_reads_match_labelled_windows_at_truncated_boundaries() {
        use super::{Bytes, Capture, Page};
        for sfp in [false, true] {
            let (width, windows): (usize, &[_]) = if sfp {
                (256, &[("a0h", Page::A0), ("a2h", Page::A2)])
            } else {
                (
                    128,
                    &[
                        ("lower", Page::Lower),
                        ("page-00h", Page::Upper(0)),
                        ("page-01h", Page::Upper(1)),
                    ],
                )
            };
            let mut image = (0..width * windows.len())
                .map(|i| (i ^ (i / 128)) as u8)
                .collect::<Vec<_>>();
            image[0] = if sfp { 0x03 } else { 0x18 };
            image[1] = 0x52;
            image[94] = 0x0a;
            for size in [0, 1, 2, 94, 95, 127, 128, 129, 255, 256, 257, image.len()] {
                let image = &image[..size];
                let parts = windows
                    .iter()
                    .zip(image.chunks(width))
                    .map(|(&(label, _), bytes)| (label, bytes))
                    .collect::<Vec<_>>();
                let flat = super::open_bytes(Bytes::Flat(image), OpenOptions::default());
                let labelled = super::open_bytes(Bytes::Pages(&parts), OpenOptions::default());
                assert_eq!(
                    flat.as_ref().err(),
                    labelled.as_ref().err(),
                    "sfp={sfp}, size={size}"
                );
                let (Ok(flat), Ok(labelled)) = (flat, labelled) else {
                    continue;
                };
                assert_eq!(flat.standard(), labelled.standard());
                let (Some(Source::Capture(flat)), Some(Source::Capture(labelled))) =
                    (flat.source, labelled.source)
                else {
                    panic!("expected capture sources")
                };
                let Capture::Flat { image, .. } = &flat else {
                    panic!("expected dense storage")
                };
                assert_eq!(
                    flat.pages().collect::<Vec<_>>(),
                    labelled.pages().collect::<Vec<_>>()
                );
                for slave_addr in [0x50, 0xa0, 0xa2] {
                    for page in [0, 1, 255] {
                        for offset in [0, 126, 127, 128, 129, 254, 255] {
                            for len in [1, 2, 16, 128, 256] {
                                for bank in [0, 1] {
                                    let r = ReadRequest {
                                        slave_addr,
                                        page,
                                        bank,
                                        offset,
                                        len,
                                    };
                                    let prefix = flat.prefix(r);
                                    assert_eq!(
                                        prefix,
                                        labelled.prefix(r),
                                        "sfp={sfp}, size={size}, {r:?}"
                                    );
                                    assert_eq!(flat.supplies(r), labelled.supplies(r));
                                    if !prefix.is_empty() {
                                        assert!(image.as_ptr_range().contains(&prefix.as_ptr()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Unified concepts never read A2h. This witnesses the dense SFF-8472
    /// split directly: dropping the second 256-byte chunk must fail here.
    #[test]
    fn dense_sff8472_split_keeps_a2h_chunk() {
        let stem = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0");
        let a0 = fs::read(stem.with_extension("a0h.bin")).unwrap();
        let a2 = fs::read(stem.with_extension("a2h.bin")).unwrap();
        let mut image = vec![0u8; 512];
        image[..a0.len()].copy_from_slice(&a0);
        image[256..256 + a2.len()].copy_from_slice(&a2);
        let temp = Temp::new();
        let path = temp.0.join("eeprom");
        fs::write(&path, &image).unwrap();
        let opened = super::open_path(&path, OpenOptions::default()).unwrap();
        let Some(Source::Capture(capture)) = opened.source else {
            panic!("expected a capture source");
        };
        let head = ReadRequest {
            slave_addr: 0xa2,
            page: 0,
            bank: 0,
            offset: 0,
            len: 16,
        };
        assert_eq!(capture.prefix(head), &image[256..272]);
        let tail = ReadRequest {
            offset: 255,
            len: 1,
            ..head
        };
        assert_eq!(capture.prefix(tail), &image[511..]);
    }
}
