//! Detected capture layouts and caller-owned transports.
use super::{ErrorKind, OpenOptions, Xcvr, XcvrError};
use openxcvr_core::{
    error::{IoError, ModuleError},
    transport::Transport,
    Family,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    path::{Path, PathBuf},
};

/// Borrowed bytes copied into an immutable capture source at open.
/// Labels match fixture suffixes: `lower`, `page-00h` through `page-ffh`,
/// `a0h`, and `a2h`. Missing pages and bytes beyond a supplied page are absent.
pub enum Bytes<'a> {
    /// Lower 128 bytes followed by 128-byte upper pages (BufTransport layout),
    /// or, for SFF-8472, A0h (256 bytes) followed by A2h (256 bytes).
    Flat(&'a [u8]),
    /// String-labelled page slices, without padding missing bytes.
    Pages(&'a [(&'a str, &'a [u8])]),
}

/// Open a caller's transport; opening reads only identifier and revision.
pub fn open_transport(
    transport: impl Transport + 'static,
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    super::handle::open_owned(Box::new(transport), options)
}

/// Open a flat image or labelled page set, copied into one in-memory source.
pub fn open_bytes(bytes: Bytes<'_>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let mut pages = BTreeMap::new();
    match bytes {
        Bytes::Pages(parts) => {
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
        }
        Bytes::Flat(image) => {
            // Reuse BufTransport's documented dense paged layout. The existing
            // SFF-8472 mmap source instead has independent A0h/A2h windows
            // (sff8472/src/mmap.rs); concatenate those for its flat image.
            let sfp = image
                .first()
                .zip(image.get(1))
                .is_some_and(|(&id, &second)| {
                    super::revision::family(id, second) == Ok(Family::Sff8472)
                });
            if sfp {
                for (index, chunk) in image.chunks(256).take(2).enumerate() {
                    pages.insert(if index == 0 { Page::A0 } else { Page::A2 }, chunk.to_vec());
                }
            } else {
                for (index, chunk) in image.chunks(128).take(257).enumerate() {
                    pages.insert(
                        if index == 0 {
                            Page::Lower
                        } else {
                            Page::Upper((index - 1) as u8)
                        },
                        chunk.to_vec(),
                    );
                }
            }
        }
    }
    open_transport(Capture { pages }, options)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Page {
    Lower,
    Upper(u8),
    A0,
    A2,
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

struct Capture {
    pages: BTreeMap<Page, Vec<u8>>,
}

// A private typed cause distinguishes missing capture bytes from *every* real
// transport failure. Never infer absence by parsing a transport error message.
#[derive(Debug)]
struct CaptureAbsent;
impl fmt::Display for CaptureAbsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("capture bytes not supplied")
    }
}
impl Error for CaptureAbsent {}
fn absent() -> ModuleError {
    ModuleError::Io(IoError::with_source(
        "capture bytes not supplied",
        CaptureAbsent,
    ))
}
pub(crate) fn is_capture_absent(error: &ModuleError) -> bool {
    error
        .source()
        .and_then(Error::source)
        .is_some_and(|e| e.is::<CaptureAbsent>())
}
impl Transport for Capture {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        if bank != 0 {
            return Err(absent());
        }
        let (key, start, limit) = match slave {
            // The identifier probe uses 0x50 even for SFF-8472, matching
            // unified::detect. Subsequent SFP reads use the adapter's A0/A2.
            0x50 if self.pages.contains_key(&Page::A0) => (Page::A0, usize::from(offset), 256),
            0xa0 if page == 0 => (Page::A0, usize::from(offset), 256),
            0xa2 if page == 0 => (Page::A2, usize::from(offset), 256),
            0x50 if page == 0 && offset < 128 => (Page::Lower, usize::from(offset), 128),
            0x50 if offset >= 128 => (Page::Upper(page), usize::from(offset - 128), 128),
            _ => return Err(absent()),
        };
        let end = start + buf.len();
        let data = self
            .pages
            .get(&key)
            .and_then(|p| p.get(start..end))
            .filter(|_| end <= limit)
            .ok_or_else(absent)?;
        buf.copy_from_slice(data);
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        Err(ModuleError::Io("capture is read-only".into()))
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Err(ModuleError::Io("capture cannot probe".into()))
    }
}

fn invalid(subject: impl AsRef<str>, detail: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidRequest,
        Some(subject.as_ref().into()),
        format!("{detail}: {}.", subject.as_ref()),
    )
}
fn os_error(path: &Path, error: std::io::Error) -> XcvrError {
    XcvrError::new(
        ErrorKind::Transport,
        Some(path.display().to_string()),
        format!("{}: {error}", path.display()),
    )
}
fn read_file(path: &Path) -> Result<Vec<u8>, XcvrError> {
    std::fs::read(path).map_err(|e| os_error(path, e))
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

fn open_unlabelled(path: &Path, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let bytes = read_file(path)?;
    if super::captures::is_ethtool_text(&bytes) {
        super::captures::open_saved_ethtool(path, &bytes, options)
    } else {
        open_bytes(Bytes::Flat(&bytes), options)
    }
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
/// Files are loaded once; queries thereafter read the in-memory transport.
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
    if metadata.is_some() {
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
/// SFF-8636 is refused because its passive layout footprint is not fully
/// qualified; CMIS 3.0 (also when assumed) is refused because its reserved-bit
/// authority is unresolved. Unknown CMIS revisions require the per-open opt-in.
/// On non-Linux platforms this returns [`ErrorKind::Unsupported`].
pub fn open_i2c(bus: impl Into<I2cSource>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(target_os = "linux")]
    {
        let path = match bus.into() {
            I2cSource::Bus(number) => PathBuf::from(format!("/dev/i2c-{number}")),
            I2cSource::Device(path) => path,
        };
        let source = openxcvr_transports::i2cdev::I2cDevBus::open(&path)
            .map_err(|e| live_error(&path.display().to_string(), e))?;
        open_i2c_bus(source, options)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (bus, options);
        Err(linux_only("open_i2c"))
    }
}

/// Open a live Linux kernel `eeprom` file. Its flat map exposes bank 0 only
/// (32896 bytes for paged CMIS/QSFP, 512 bytes for SFP). Opening and handle
/// queries never write the file. Revision options match [`open_transport`].
/// On non-Linux platforms this returns [`ErrorKind::Unsupported`].
pub fn open_eeprom(path: impl AsRef<Path>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(target_os = "linux")]
    {
        let path = path.as_ref();
        let source = openxcvr_transports::eeprom_file::EepromFile::open(path).map_err(|e| {
            XcvrError::new(
                ErrorKind::Transport,
                Some(path.display().to_string()),
                format!("{}: {e}", path.display()),
            )
        })?;
        open_transport(source, options)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, options);
        Err(linux_only("open_eeprom"))
    }
}

/// Open OpenXCVR kernel-module port N via `/sys/class/xcvr/xcvr<N>/eeprom`.
/// Like [`open_eeprom`], the kernel's flat map reaches bank 0 only; no file
/// writes occur. An absent port is a transport error naming port and path.
/// On non-Linux platforms this returns [`ErrorKind::Unsupported`].
pub fn open_kmod(port: u32, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    #[cfg(target_os = "linux")]
    {
        open_kmod_at(Path::new("/sys"), port, options)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (port, options);
        Err(linux_only("open_kmod"))
    }
}

#[cfg(not(target_os = "linux"))]
fn linux_only(call: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::Unsupported,
        Some(call.into()),
        format!("{call} is Linux-only."),
    )
}

#[cfg(target_os = "linux")]
fn open_kmod_at(root: &Path, port: u32, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let path = root.join(format!("class/xcvr/xcvr{port}/eeprom"));
    open_eeprom(&path, options).map_err(|e| {
        XcvrError::new(
            e.kind(),
            Some(path.display().to_string()),
            format!("OpenXCVR port {port} ({}): {e}", path.display()),
        )
    })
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
}

#[cfg(target_os = "linux")]
fn i2c_timing() -> openxcvr_transports::paged::Timing {
    use openxcvr_core::transports::linux_i2c::{PAGE_SELECT_HOLD, TBUF_STANDARD};
    use std::time::Duration;
    // CMIS 5.3 § 10.2.2 Table 10-4: tBPC = 10 ms. SFF-8472 Rev 12.5a
    // §§ 4.3, 10.3 specify A2h page selection and a momentary wait, but no
    // numeric page-change time (§ 4.1 delegates hardware timing); use tBPC for A2h too,
    // not a claimed SFF-8472 limit. No data writes are possible through
    // this adapter: write_block is the minimal byte unit and write_settle
    // is unused. Still supply CMIS 5.3 Table B-4's max tWR = 80 ms.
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

#[cfg(target_os = "linux")]
fn open_i2c_bus(
    mut bus: impl openxcvr_transports::bus::I2cBus + 'static,
    options: OpenOptions,
) -> Result<Xcvr, XcvrError> {
    use openxcvr_transports::{bus::Address7, paged::Memory};
    use std::time::Instant;
    let timing = i2c_timing();
    // Establish the unified revision error shape before layout discovery's
    // deliberately narrower Unsupported error domain. open_transport still
    // establishes the handle's standard from its own fresh observations.
    let mut prefix = [0; 2];
    bus.write_read(
        Address7::new(0x50).expect("module address"),
        &[0],
        &mut prefix,
        Instant::now() + timing.timeout,
    )
    .map_err(|e| live_error("open_i2c identifier", e))?;
    let family = super::revision::family(prefix[0], prefix[1])?;
    if family == Family::Cmis {
        super::revision::decide(family, prefix[1], options)?;
    }
    let layout = crate::live::discover_layout_with_options(
        &mut bus,
        Instant::now() + timing.timeout,
        options,
    )
    .map_err(|e| live_error("open_i2c layout", e))?;
    let memory = Memory::new(bus, layout, timing).map_err(|e| live_error("open_i2c", e))?;
    let mut handle = open_transport(I2cMemory(memory), options)?;
    handle.flat_memory = match layout {
        openxcvr_transports::paged::Layout::Cmis { flat }
        | openxcvr_transports::paged::Layout::Sff8636 { flat } => Some(flat),
        _ => None,
    };
    Ok(handle)
}

#[cfg(target_os = "linux")]
struct I2cMemory<B>(openxcvr_transports::paged::Memory<B>);
#[cfg(target_os = "linux")]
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
        ] {
            let e = result.err().expect("Linux-only open");
            assert_eq!(e.kind(), ErrorKind::Unsupported);
            assert!(e.message().contains(call));
            assert!(e.message().contains("Linux-only"));
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod live_tests {
    use super::*;
    use openxcvr_transports::{
        bus::{Address7, I2cBus, Limits},
        Result as BusResult,
    };
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::atomic::{AtomicUsize, Ordering},
        time::Instant,
    };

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
    type Writes = Rc<RefCell<Vec<Vec<u8>>>>;
    struct Script {
        image: Vec<u8>,
        page: u8,
        writes: Writes,
    }
    impl Script {
        fn new(image: Vec<u8>) -> (Self, Writes) {
            let writes = Rc::new(RefCell::new(vec![]));
            (
                Self {
                    image,
                    page: 0,
                    writes: writes.clone(),
                },
                writes,
            )
        }
    }
    impl I2cBus for Script {
        fn limits(&self) -> Limits {
            Limits {
                write: 256,
                read: 256,
                prefix: 1,
            }
        }
        fn write(&mut self, a: Address7, bytes: &[u8], _: Instant) -> BusResult<()> {
            assert_eq!(a.get(), 0x50);
            assert_eq!(bytes.len(), 3, "one WRITE must carry both selectors");
            assert_eq!(bytes[0], 126);
            assert_eq!(bytes[1], 0, "fixture exposes bank zero");
            self.page = bytes[2];
            self.writes.borrow_mut().push(bytes.into());
            Ok(())
        }
        fn write_read(
            &mut self,
            a: Address7,
            prefix: &[u8],
            out: &mut [u8],
            _: Instant,
        ) -> BusResult<()> {
            assert_eq!(a.get(), 0x50);
            assert_eq!(prefix.len(), 1);
            let at = usize::from(prefix[0]);
            let start = if at < 128 {
                at
            } else {
                at + usize::from(self.page) * 128
            };
            out.copy_from_slice(&self.image[start..start + out.len()]);
            Ok(())
        }
    }

    #[test]
    fn scripted_i2c_identity_matches_capture_and_only_selects_once() {
        let (bus, writes) = Script::new(paged(&cmis()));
        let mut h = open_i2c_bus(bus, OpenOptions::default()).unwrap();
        assert!(writes.borrow().is_empty(), "opening selects no pages");
        let mut saved = open_path(cmis(), OpenOptions::default()).unwrap();
        assert_eq!(h.standard(), saved.standard());
        assert_eq!(h.identity().unwrap(), saved.identity().unwrap());
        h.identity().unwrap();
        assert_eq!(*writes.borrow(), vec![vec![126, 0, 0]]);
    }

    #[test]
    fn scripted_i2c_refusals_and_assumed_revisions() {
        let strict = OpenOptions::default();
        let opted = strict.with_assume_nearest_revision(true);
        for revision in [0x55, 0x60, 0x00] {
            let mut image = paged(&cmis());
            image[1] = revision;
            let (bus, writes) = Script::new(image.clone());
            let e = open_i2c_bus(bus, strict).err().unwrap();
            assert_eq!(e.kind(), ErrorKind::UnknownRevision);
            assert!(e.message().contains("assume_nearest_revision"));
            assert!(writes.borrow().is_empty());
            let (bus, _) = Script::new(image.clone());
            let mut h = open_i2c_bus(bus, opted).unwrap();
            let mut saved = open_bytes(Bytes::Flat(&image), opted).unwrap();
            assert_eq!(h.standard(), saved.standard());
            assert!(h.standard().assumed);
            assert_eq!(h.identity().unwrap(), saved.identity().unwrap());
        }
        for revision in [0x30, 0x31] {
            for options in [strict, opted] {
                let mut image = paged(&cmis());
                image[1] = revision;
                let (bus, writes) = Script::new(image);
                let e = open_i2c_bus(bus, options).err().unwrap();
                if revision == 0x31 && !options.assume_nearest_revision {
                    assert_eq!(e.kind(), ErrorKind::UnknownRevision);
                } else {
                    assert_eq!(e.kind(), ErrorKind::Unsupported);
                    assert!(e
                        .message()
                        .contains("CMIS 3.0 reserved-bit authority is unresolved"));
                }
                assert!(writes.borrow().is_empty());
            }
        }
        let stem = fixture("sff-8636/finisar-ftlc9551repm-100g-sr4");
        for options in [strict, opted] {
            let (bus, writes) = Script::new(paged(&stem));
            let e = open_i2c_bus(bus, options).err().unwrap();
            assert_eq!(e.kind(), ErrorKind::Unsupported);
            assert!(e
                .message()
                .contains("passive layout footprint is not fully qualified"));
            assert!(writes.borrow().is_empty());
        }
    }

    #[test]
    fn kmod_uses_the_named_port_eeprom_and_reports_absent_path() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let root = Dir(std::env::temp_dir().join(format!(
            "openxcvr-sysfs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        let port = root.0.join("class/xcvr/xcvr27");
        std::fs::create_dir_all(&port).unwrap();
        let path = port.join("eeprom");
        let image = paged(&cmis());
        std::fs::write(&path, &image).unwrap();
        let mut kmod = open_kmod_at(&root.0, 27, OpenOptions::default()).unwrap();
        let mut eeprom = open_eeprom(&path, OpenOptions::default()).unwrap();
        let mut saved = open_path(cmis(), OpenOptions::default()).unwrap();
        assert_eq!(kmod.standard(), eeprom.standard());
        assert_eq!(kmod.standard(), saved.standard());
        assert_eq!(kmod.identity().unwrap(), eeprom.identity().unwrap());
        assert_eq!(kmod.identity().unwrap(), saved.identity().unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), image);
        let e = open_kmod_at(&root.0, 28, OpenOptions::default())
            .err()
            .unwrap();
        assert_eq!(e.kind(), ErrorKind::Transport);
        assert!(e.message().contains("port 28"));
        assert!(e.message().contains(
            &root
                .0
                .join("class/xcvr/xcvr28/eeprom")
                .display()
                .to_string()
        ));
    }
}

#[cfg(test)]
mod dense_sfp_tests {
    use super::OpenOptions;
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
        let mut opened = super::open_path(&path, OpenOptions::default()).unwrap();
        let source = opened.source.as_mut().expect("capture transport");
        let mut head = [0u8; 16];
        source.read(0xa2, 0, 0, 0, &mut head).unwrap();
        assert_eq!(head, image[256..272]);
        let mut tail = [0u8; 1];
        source.read(0xa2, 0, 0, 255, &mut tail).unwrap();
        assert_eq!(tail[0], image[511]);
    }
}
