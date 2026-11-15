//! Detected capture layouts and caller-owned transports.
use super::{handle::acquire, pure, ErrorKind, OpenOptions, Xcvr, XcvrError};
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
    let mut source: Box<dyn Transport> = Box::new(transport);
    let view = acquire(source.as_mut(), None, |view| Ok(pure::standard_plan(view)))?;
    let standard = pure::standard(&view, options)?;
    Ok(Xcvr { source, standard })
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

/// Detect a fixture page set, A0h/A2h pair, dense file, capture stem, or a
/// directory containing exactly one capture. Markdown companions are ignored.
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
            None => open_bytes(Bytes::Flat(&read_file(capture)?), options),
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
        return open_bytes(Bytes::Flat(&read_file(path)?), options);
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
