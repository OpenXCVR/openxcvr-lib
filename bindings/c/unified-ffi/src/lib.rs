//! Owned C interface to the unified core. See the generated unified.h contract.
#![allow(non_camel_case_types, clippy::missing_safety_doc)]

#[macro_use]
#[allow(dead_code, unused_variables, clippy::match_single_binding)]
mod generated;
mod controls;
mod live;
mod procedures;
mod rich;
mod underneath;
pub use controls::*;
pub use generated::*;
pub use live::*;
pub use procedures::*;
pub use underneath::*;

use openxcvr::{
    core::{error::ModuleError, transport::Transport, Family},
    xcvr::{
        self, json, pure, Area, Concept, Dbm, ErrorKind, OpenOptions, Standard, Value, Xcvr,
        XcvrError,
    },
};
use std::{
    cell::UnsafeCell,
    ffi::{c_char, c_void, CStr, CString, OsStr},
    mem::{offset_of, size_of},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr, slice,
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;

#[no_mangle]
pub extern "C" fn openxcvr_unified_abi_version() -> u32 {
    OPENXCVR_UNIFIED_ABI_VERSION
}

type Result<T> = std::result::Result<T, XcvrError>;
fn invalid(message: &str) -> XcvrError {
    XcvrError::new(ErrorKind::InvalidRequest, None, message)
}
fn internal() -> XcvrError {
    XcvrError::new(ErrorKind::InvalidData, None, "internal error")
}
fn caught<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(internal()))
}
fn code(error: &XcvrError) -> i32 {
    error_kind_code(error.kind().as_str()).expect("complete generated error kinds")
}

/// Private owner; no mutable Xcvr reference exists until busy is acquired.
/// In particular, a callback can reject a recursive call without aliasing Xcvr.
pub struct openxcvr_unified_xcvr {
    busy: AtomicBool,
    value: UnsafeCell<Xcvr>,
}
struct Busy<'a>(&'a AtomicBool);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
unsafe fn handle<T>(
    p: *const openxcvr_unified_xcvr,
    f: impl FnOnce(&mut Xcvr) -> Result<T>,
) -> Result<T> {
    let h = p.as_ref().ok_or_else(|| invalid("NULL handle"))?;
    if h.busy
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return Err(invalid("handle is busy; callback re-entry is forbidden"));
    }
    let _busy = Busy(&h.busy);
    f(&mut *h.value.get())
}
fn own_handle(value: Xcvr) -> *mut openxcvr_unified_xcvr {
    Box::into_raw(Box::new(openxcvr_unified_xcvr {
        busy: AtomicBool::new(false),
        value: UnsafeCell::new(value),
    }))
}

// All public owned objects have their immutable C prefix first. No member pointer
// is itself an allocation handle; freeing the enclosing owner releases everything.
#[repr(C)]
struct Owned<T> {
    public: T,
    strings: Vec<Box<[u8]>>,
    records: RecordListStorage,
    lanes: LaneStorage,
}
impl<T> Owned<T> {
    fn new(public: T) -> Self {
        Self {
            public,
            strings: Vec::new(),
            records: RecordListStorage::default(),
            lanes: LaneStorage::default(),
        }
    }
    fn text(&mut self, text: &str) -> openxcvr_unified_text {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        let bytes = bytes.into_boxed_slice();
        let value = openxcvr_unified_text {
            data: bytes.as_ptr().cast(),
            len: text.len(),
        };
        self.strings.push(bytes);
        value
    }
    fn into_raw(self) -> *mut T {
        Box::into_raw(Box::new(self)).cast()
    }
}
#[repr(C)]
struct OwnedError {
    owned: Owned<openxcvr_unified_error>,
    source: XcvrError,
}
fn own_error(error: XcvrError) -> *mut openxcvr_unified_error {
    let mut owned = Owned::new(openxcvr_unified_error {
        size: size_of::<openxcvr_unified_error>(),
        version: 1,
        kind: code(&error),
        subject: openxcvr_unified_text {
            data: ptr::null(),
            len: 0,
        },
        message: openxcvr_unified_text {
            data: ptr::null(),
            len: 0,
        },
    });
    owned.public.message = owned.text(error.message());
    if let Some(subject) = error.subject() {
        owned.public.subject = owned.text(subject);
    }
    Box::into_raw(Box::new(OwnedError {
        owned,
        source: error,
    }))
    .cast()
}
#[repr(C)]
struct OwnedCapabilities {
    public: openxcvr_unified_capability_list,
    items: Box<[openxcvr_unified_capability]>,
}

// T is only instantiated with all-zero-valid C structs and raw pointers. Initialize
// all non-NULL slots, including err, before validation or any core/transport call.
unsafe fn typed<T>(
    out: *mut T,
    err: *mut *mut openxcvr_unified_error,
    f: impl FnOnce() -> Result<T>,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if !out.is_null() {
            ptr::write_bytes(out, 0, 1);
        }
        if !err.is_null() {
            *err = ptr::null_mut();
        }
        let result = caught(|| {
            if out.is_null() {
                return Err(invalid("NULL result output"));
            }
            f()
        });
        match result {
            Ok(value) => {
                out.write(value);
                0
            }
            Err(error) => {
                let status = code(&error);
                if !err.is_null() {
                    *err = own_error(error);
                }
                status
            }
        }
    }))
    .unwrap_or(OPENXCVR_UNIFIED_ERROR_KIND_INVALID_DATA)
}
unsafe fn json_output(
    out: *mut *mut c_char,
    len: *mut usize,
    f: impl FnOnce() -> Result<String>,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if !out.is_null() {
            *out = ptr::null_mut();
        }
        if !len.is_null() {
            *len = 0;
        }
        if out.is_null() || len.is_null() {
            return OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST;
        }
        let (status, text) = match caught(f) {
            Ok(text) => (0, text),
            Err(error) => (code(&error), json::error(&error)),
        };
        let string = CString::new(text).expect("canonical JSON contains no raw NUL");
        *len = string.as_bytes().len();
        *out = string.into_raw();
        status
    }))
    .unwrap_or(OPENXCVR_UNIFIED_ERROR_KIND_INVALID_DATA)
}
fn swallow(f: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

// Read only whole fields within the declared prefix, never &*caller_struct.
unsafe fn field<T: Copy>(base: *const u8, size: usize, offset: usize) -> Option<T> {
    (offset.checked_add(size_of::<T>())? <= size)
        .then(|| base.add(offset).cast::<T>().read_unaligned())
}
unsafe fn options(p: *const openxcvr_unified_options) -> Result<OpenOptions> {
    if p.is_null() {
        return Ok(OpenOptions::default());
    }
    let size = p.cast::<usize>().read_unaligned();
    if size < size_of::<usize>() {
        return Err(invalid("options size does not cover header"));
    }
    // Read C bool as a byte: even an invalid bool representation is rejected,
    // rather than creating an invalid Rust bool from caller-controlled storage.
    let assume = field::<u8>(
        p.cast(),
        size,
        offset_of!(openxcvr_unified_options, assume_nearest_revision),
    )
    .unwrap_or(0);
    let acknowledge = field::<u8>(
        p.cast(),
        size,
        offset_of!(openxcvr_unified_options, acknowledge_startup_interrupt),
    )
    .unwrap_or(0);
    if assume > 1 || acknowledge > 1 {
        return Err(invalid("invalid options boolean"));
    }
    Ok(OpenOptions::default()
        .with_assume_nearest_revision(assume != 0)
        .with_acknowledge_startup_interrupt(acknowledge != 0))
}
struct CallbackTransport {
    ctx: *mut c_void,
    read: ReadCallback,
    write: Option<WriteCallback>,
}
fn callback_status(status: i32) -> std::result::Result<(), ModuleError> {
    if status == 0 {
        Ok(())
    } else {
        Err(ModuleError::Io(
            format!("transport callback returned status {status}").into(),
        ))
    }
}
impl Transport for CallbackTransport {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> std::result::Result<(), ModuleError> {
        callback_status(unsafe {
            (self.read)(
                self.ctx,
                slave,
                page,
                bank,
                offset,
                buf.as_mut_ptr(),
                buf.len(),
            )
        })
    }
    fn write(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> std::result::Result<(), ModuleError> {
        let write = self
            .write
            .ok_or_else(|| ModuleError::Io("write callback not supplied".into()))?;
        callback_status(unsafe {
            write(
                self.ctx,
                slave,
                page,
                bank,
                offset,
                data.as_ptr(),
                data.len(),
            )
        })
    }
    fn probe(&mut self) -> std::result::Result<(), ModuleError> {
        self.read(0x50, 0, 0, 0, &mut [0])
    }
}
unsafe fn transport(p: *const openxcvr_unified_transport) -> Result<CallbackTransport> {
    if p.is_null() {
        return Err(invalid("NULL transport"));
    }
    let size = p.cast::<usize>().read_unaligned();
    let base = p.cast();
    let read =
        field::<Option<ReadCallback>>(base, size, offset_of!(openxcvr_unified_transport, read))
            .flatten()
            .ok_or_else(|| invalid("transport size must cover a non-NULL read callback"))?;
    Ok(CallbackTransport {
        ctx: field(base, size, offset_of!(openxcvr_unified_transport, ctx))
            .unwrap_or(ptr::null_mut()),
        read,
        write: field(base, size, offset_of!(openxcvr_unified_transport, write)).flatten(),
    })
}
fn standard(s: Standard) -> Result<openxcvr_unified_standard> {
    let family = match s.family {
        Family::Cmis => OPENXCVR_UNIFIED_FAMILY_CMIS,
        Family::Sff8636 => OPENXCVR_UNIFIED_FAMILY_SFF_8636,
        Family::Sff8472 => OPENXCVR_UNIFIED_FAMILY_SFF_8472,
        _ => return Err(internal()),
    };
    Ok(openxcvr_unified_standard {
        family,
        reported_revision: s.reported_revision,
        decoded_major: s.decoded_revision.major,
        decoded_minor: s.decoded_revision.minor,
        assumed: s.assumed,
    })
}
fn concept(code: i32) -> Result<Concept> {
    Concept::ALL
        .iter()
        .copied()
        .find(|c| concept_code(c.name()) == Some(code))
        .ok_or_else(|| invalid("unknown concept code"))
}
fn capability(c: Concept, s: pure::Support) -> Result<openxcvr_unified_capability> {
    Ok(openxcvr_unified_capability {
        concept: concept_code(c.name()).ok_or_else(internal)?,
        supported: matches!(s, pure::Support::Supported),
        reason: match s {
            pure::Support::Supported => 0,
            pure::Support::Unsupported(reason) => {
                reason_code(reason.as_str()).ok_or_else(internal)?
            }
        },
    })
}
fn dbm_leaf(value: Dbm) -> Leaf {
    match value {
        Dbm::NoPower => Leaf::Dbm {
            no_power: true,
            dbm: 0.0,
        },
        Dbm::Value(dbm) => Leaf::Dbm {
            no_power: false,
            dbm,
        },
    }
}
fn record_members<T>(
    owner: &mut Owned<T>,
    record: Concept,
    members: Vec<(Concept, Value)>,
) -> Result<Vec<(i32, Leaf)>> {
    members
        .into_iter()
        .map(|(member, value)| {
            if member.record() != Some(record) {
                return Err(internal());
            }
            Ok((
                concept_code(member.name()).ok_or_else(internal)?,
                leaf(owner, member, value)?,
            ))
        })
        .collect()
}

fn leaf<T>(owner: &mut Owned<T>, concept: Concept, value: Value) -> Result<Leaf> {
    Ok(match value {
        Value::Text(text) => {
            let t = owner.text(&text);
            Leaf::Text {
                data: t.data,
                len: t.len,
            }
        }
        Value::Count(n) => Leaf::Count(n),
        Value::Flag(b) => Leaf::Flag(b),
        Value::Quantity(n) => Leaf::Quantity(n),
        Value::Dbm(dbm) => dbm_leaf(dbm),
        Value::Lanes(lanes) => {
            let code = concept_code(concept.name()).ok_or_else(internal)?;
            let rows = lanes
                .into_iter()
                .map(|lane| {
                    let value = match lane.value {
                        value @ (Value::Count(_)
                        | Value::Quantity(_)
                        | Value::Dbm(_)
                        | Value::Flag(_)
                        | Value::Enumeration { .. }) => leaf(owner, concept, value)?,
                        Value::Record(members) => {
                            let members = record_members(owner, concept, members)?;
                            project_lane_record(code, members).map_err(|_| internal())?
                        }
                        _ => return Err(internal()),
                    };
                    Ok((lane.lane, value))
                })
                .collect::<Result<Vec<_>>>()?;
            owner
                .lanes
                .project(code, rows.into_iter().map(Ok))
                .map_err(|_| internal())?
        }
        Value::Enumeration { name, unified } => {
            // Enumeration lookup is generated. No concept field or enumeration
            // names occur here.
            let enumeration = concept.enumeration().ok_or_else(internal)?;
            let code =
                enumeration_code(enumeration, unified.unwrap_or("none")).ok_or_else(internal)?;
            let name = owner.text(&name);
            Leaf::Enumeration {
                name_data: name.data,
                name_len: name.len,
                code,
            }
        }
        Value::List(values) => {
            let code = concept_code(concept.name()).ok_or_else(internal)?;
            let rows = values
                .into_iter()
                .map(|value| match value {
                    Value::Record(members) => record_members(owner, concept, members),
                    _ => Err(internal()),
                })
                .collect::<Result<Vec<_>>>()?;
            owner.records.project(code, rows).map_err(|_| internal())?
        }
        _ => return Err(internal()),
    })
}

unsafe fn string_arg<'a>(arg: *const c_char, name: &str) -> Result<&'a CStr> {
    if arg.is_null() {
        return Err(invalid(&format!("NULL {name}")));
    }
    Ok(CStr::from_ptr(arg))
}
unsafe fn path_arg<'a>(arg: *const c_char) -> Result<&'a OsStr> {
    let arg = string_arg(arg, "path")?;
    #[cfg(unix)]
    let path = OsStr::from_bytes(arg.to_bytes());
    #[cfg(not(unix))]
    let path = OsStr::new(arg.to_str().map_err(|_| invalid("path is not UTF-8"))?);
    Ok(path)
}
unsafe fn text_arg<'a>(arg: *const c_char, name: &str) -> Result<&'a str> {
    string_arg(arg, name)?
        .to_str()
        .map_err(|_| invalid(&format!("{name} is not UTF-8")))
}
macro_rules! export_open {
    ($name:ident, $arg:ident: $ty:ty => $body:expr) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(
            $arg: $ty,
            opts: *const openxcvr_unified_options,
            out: *mut *mut openxcvr_unified_xcvr,
            err: *mut *mut openxcvr_unified_error,
        ) -> i32 {
            typed(out, err, || ($body)($arg, options(opts)?).map(own_handle))
        }
    };
}
export_open!(openxcvr_unified_open_path, path: *const c_char => |p, o| xcvr::open_path(path_arg(p)?, o));
export_open!(openxcvr_unified_open_eeprom, path: *const c_char => |p, o| xcvr::open_eeprom(path_arg(p)?, o));
export_open!(openxcvr_unified_open_i2c, bus: u32 => xcvr::open_i2c);
export_open!(openxcvr_unified_open_i2c_path, device: *const c_char => |p, o| xcvr::open_i2c(std::path::Path::new(path_arg(p)?), o));
export_open!(openxcvr_unified_open_kmod, port: u32 => xcvr::open_kmod);

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_open_pages(
    pages: *const openxcvr_unified_page_input,
    count: usize,
    opts: *const openxcvr_unified_options,
    out: *mut *mut openxcvr_unified_xcvr,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        if count == 0 || count > 257 || pages.is_null() {
            return Err(invalid("expected 1 to 257 labelled pages"));
        }
        let opts = options(opts)?;
        let parts = slice::from_raw_parts(pages, count)
            .iter()
            .map(|part| {
                if part.bytes.data.is_null() || part.bytes.len > isize::MAX as usize {
                    return Err(invalid("NULL page bytes or length exceeds pointer range"));
                }
                Ok((
                    text_arg(part.label, "page label")?,
                    slice::from_raw_parts(part.bytes.data, part.bytes.len),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        xcvr::open_bytes(xcvr::Bytes::Pages(&parts), opts).map(own_handle)
    })
}

/// An independent raw transport, never returned by a handle.
pub struct openxcvr_unified_live_transport(Box<dyn Transport>);

unsafe fn open_live_transport(
    source: impl FnOnce() -> Result<xcvr::I2cSource>,
    eeprom: bool,
    opts: *const openxcvr_unified_options,
    out: *mut *mut openxcvr_unified_live_transport,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        let options = options(opts)?;
        let source = source()?;
        #[cfg(target_os = "linux")]
        {
            let transport: Box<dyn Transport> = if eeprom {
                let xcvr::I2cSource::Device(path) = source else {
                    return Err(internal());
                };
                Box::new(xcvr::open_eeprom_transport(path, options)?)
            } else {
                Box::new(xcvr::open_i2c_transport(source, options)?)
            };
            Ok(Box::into_raw(Box::new(openxcvr_unified_live_transport(
                transport,
            ))))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (source, options);
            let subject = if eeprom {
                "open_eeprom_transport"
            } else {
                "open_i2c_transport"
            };
            Err(XcvrError::new(
                ErrorKind::Unsupported,
                Some(subject.into()),
                format!("{subject} is Linux-only."),
            ))
        }
    })
}

macro_rules! export_open_live_transport {
    ($name:ident, $arg:ident: $ty:ty => $source:expr, $eeprom:expr) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(
            $arg: $ty,
            opts: *const openxcvr_unified_options,
            out: *mut *mut openxcvr_unified_live_transport,
            err: *mut *mut openxcvr_unified_error,
        ) -> i32 {
            open_live_transport(|| $source, $eeprom, opts, out, err)
        }
    };
}
export_open_live_transport!(openxcvr_unified_open_i2c_transport, bus: u32 => Ok(bus.into()), false);
export_open_live_transport!(openxcvr_unified_open_i2c_path_transport, path: *const c_char => Ok(std::path::Path::new(path_arg(path)?).into()), false);
export_open_live_transport!(openxcvr_unified_open_eeprom_transport, path: *const c_char => Ok(std::path::Path::new(path_arg(path)?).into()), true);

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_transport_read(
    p: *mut openxcvr_unified_live_transport,
    slave: u8,
    page: u8,
    bank: u8,
    offset: u8,
    data: *mut u8,
    len: usize,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(&mut (), err, || {
        let t = p.as_mut().ok_or_else(|| invalid("NULL live transport"))?;
        if data.is_null() || len == 0 || len > 256 - usize::from(offset) {
            return Err(invalid(
                "expected a nonempty transport buffer within one address space",
            ));
        }
        // The caller buffer may be uninitialized, so it must not be turned
        // into a Rust slice. Read into an initialized local buffer and copy
        // into the caller buffer only after the transport succeeds; a failed
        // read therefore leaves the caller buffer untouched.
        let mut buffer = [0u8; 256];
        t.0.read(slave, page, bank, offset, &mut buffer[..len])
            .map_err(|e| XcvrError::from_transfer("read", &e))?;
        ptr::copy_nonoverlapping(buffer.as_ptr(), data, len);
        Ok(())
    })
}

macro_rules! export_transport_io {
    ($name:ident, $method:ident, $mutability:tt, $slice:ident) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(
            p: *mut openxcvr_unified_live_transport, slave: u8, page: u8, bank: u8, offset: u8,
            data: *$mutability u8, len: usize, err: *mut *mut openxcvr_unified_error,
        ) -> i32 {
            typed(&mut (), err, || {
                let t = p.as_mut().ok_or_else(|| invalid("NULL live transport"))?;
                if data.is_null() || len == 0 || len > 256 - usize::from(offset) {
                    return Err(invalid("expected a nonempty transport buffer within one address space"));
                }
                t.0.$method(slave, page, bank, offset, slice::$slice(data, len))
                    .map_err(|e| XcvrError::from_transfer(stringify!($method), &e))
            })
        }
    };
}
export_transport_io!(
    openxcvr_unified_transport_write,
    write,
    const,
    from_raw_parts
);

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_transport_close(p: *mut openxcvr_unified_live_transport) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_open_bytes(
    data: *const u8,
    len: usize,
    opts: *const openxcvr_unified_options,
    out: *mut *mut openxcvr_unified_xcvr,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        if data.is_null() {
            return Err(invalid("NULL bytes"));
        }
        if len > isize::MAX as usize {
            return Err(invalid("bytes length exceeds pointer range"));
        }
        xcvr::open_bytes(
            xcvr::Bytes::Flat(slice::from_raw_parts(data, len)),
            options(opts)?,
        )
        .map(own_handle)
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_open_transport(
    t: *const openxcvr_unified_transport,
    opts: *const openxcvr_unified_options,
    out: *mut *mut openxcvr_unified_xcvr,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        xcvr::open_transport(transport(t)?, options(opts)?).map(own_handle)
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_close(p: *mut openxcvr_unified_xcvr) {
    swallow(|| {
        if !p.is_null() && !(*p).busy.load(Ordering::Acquire) {
            drop(Box::from_raw(p));
        }
    });
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_get_standard(
    p: *const openxcvr_unified_xcvr,
    out: *mut openxcvr_unified_standard,
) -> i32 {
    typed(out, ptr::null_mut(), || {
        handle(p, |h| standard(h.standard()))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_get_standard_json(
    p: *const openxcvr_unified_xcvr,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || handle(p, |h| json::standard(h.standard())))
}
// One projection for every area the header publishes. Callers pass the
// generated area's constructor, setter, and handle method; identity's bytes,
// errors, and free pairing stay the behavior this used to spell out inline.
unsafe fn read_published_area<T, R, S>(
    p: *mut openxcvr_unified_xcvr,
    out: *mut *mut T,
    err: *mut *mut openxcvr_unified_error,
    fresh: fn() -> T,
    stamp: S,
    apply: fn(&mut T, i32, Leaf) -> std::result::Result<(), SetError>,
    read: R,
) -> i32
where
    R: FnOnce(&mut Xcvr) -> Result<(Standard, Vec<(Concept, Value)>)>,
    S: FnOnce(&mut T, openxcvr_unified_standard),
{
    typed(out, err, || {
        handle(p, |h| {
            let (provenance, values) = read(h)?;
            Ok(project_area(fresh(), stamp, apply, provenance, values)?.into_raw())
        })
    })
}
fn project_area<T>(
    fresh: T,
    stamp: impl FnOnce(&mut T, openxcvr_unified_standard),
    apply: fn(&mut T, i32, Leaf) -> std::result::Result<(), SetError>,
    provenance: Standard,
    values: Vec<(Concept, Value)>,
) -> Result<Owned<T>> {
    let mut owner = Owned::new(fresh);
    stamp(&mut owner.public, standard(provenance)?);
    for (concept, value) in values {
        let value = leaf(&mut owner, concept, value)?;
        apply(
            &mut owner.public,
            concept_code(concept.name()).ok_or_else(internal)?,
            value,
        )
        .map_err(|_| internal())?;
    }
    Ok(owner)
}
unsafe fn read_published_area_json<R>(
    p: *mut openxcvr_unified_xcvr,
    out: *mut *mut c_char,
    len: *mut usize,
    area: Area,
    read: R,
) -> i32
where
    R: FnOnce(&mut Xcvr) -> Result<(Standard, Vec<(Concept, Value)>)>,
{
    json_output(out, len, || {
        handle(p, |h| {
            let (provenance, values) = read(h)?;
            json::area(area, provenance, &values)
        })
    })
}
unsafe fn free_published_area<T>(p: *mut T) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p.cast::<Owned<T>>()));
        }
    });
}
macro_rules! export_published_area {
    ($read:ident, $json:ident, $free:ident, $method:ident, $ty:ident, $area:path) => {
        #[no_mangle]
        pub unsafe extern "C" fn $read(
            p: *mut openxcvr_unified_xcvr,
            out: *mut *mut $ty,
            err: *mut *mut openxcvr_unified_error,
        ) -> i32 {
            read_published_area(
                p,
                out,
                err,
                $ty::new,
                |area, value| area.standard = value,
                $ty::set,
                |handle: &mut Xcvr| {
                    let value = handle.$method()?;
                    Ok((value.standard, value.values()))
                },
            )
        }
        #[no_mangle]
        pub unsafe extern "C" fn $json(
            p: *mut openxcvr_unified_xcvr,
            out: *mut *mut c_char,
            len: *mut usize,
        ) -> i32 {
            read_published_area_json(p, out, len, $area, |handle: &mut Xcvr| {
                let value = handle.$method()?;
                Ok((value.standard, value.values()))
            })
        }
        #[no_mangle]
        pub unsafe extern "C" fn $free(p: *mut $ty) {
            free_published_area(p);
        }
    };
}
bind_published_areas!(export_published_area);
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_read_summary(
    p: *mut openxcvr_unified_xcvr,
    out: *mut *mut openxcvr_unified_summary,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            let summary = h.summary()?;
            let provenance = standard(summary.standard)?;
            macro_rules! child {
                ($field:ident, $ty:ident) => {
                    summary
                        .$field
                        .as_ref()
                        .map(|value| {
                            project_area(
                                $ty::new(),
                                |area, s| area.standard = s,
                                $ty::set,
                                value.standard,
                                value.values(),
                            )
                        })
                        .transpose()?
                };
            }
            // Keep ownership in Rust until all fallible projections succeed.
            let identity = child!(identity, openxcvr_unified_identity);
            let media = child!(media, openxcvr_unified_media);
            let readings = child!(readings, openxcvr_unified_readings);
            let health = child!(health, openxcvr_unified_health);
            let status = child!(status, openxcvr_unified_status);
            Ok(Box::into_raw(Box::new(openxcvr_unified_summary {
                size: size_of::<openxcvr_unified_summary>(),
                version: OPENXCVR_UNIFIED_SUMMARY_VERSION,
                standard: provenance,
                identity: area_pointer(identity),
                media: area_pointer(media),
                readings: area_pointer(readings),
                health: area_pointer(health),
                status: area_pointer(status),
            })))
        })
    })
}
fn area_pointer<T>(owner: Option<Owned<T>>) -> *mut T {
    owner.map_or(ptr::null_mut(), Owned::into_raw)
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_read_summary_json(
    p: *mut openxcvr_unified_xcvr,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || handle(p, |h| json::summary(&h.summary()?)))
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_summary_free(p: *mut openxcvr_unified_summary) {
    swallow(|| {
        if !p.is_null() {
            let summary = Box::from_raw(p);
            free_published_area(summary.identity);
            free_published_area(summary.media);
            free_published_area(summary.readings);
            free_published_area(summary.health);
            free_published_area(summary.status);
        }
    });
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_list_capabilities(
    p: *mut openxcvr_unified_xcvr,
    out: *mut *mut openxcvr_unified_capability_list,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            let items = h
                .capabilities()?
                .into_iter()
                .map(|c| capability(c.concept, c.support))
                .collect::<Result<Vec<_>>>()?
                .into_boxed_slice();
            let public = openxcvr_unified_capability_list {
                size: size_of::<openxcvr_unified_capability_list>(),
                version: 1,
                standard: standard(h.standard())?,
                items: items.as_ptr(),
                count: items.len(),
            };
            Ok(Box::into_raw(Box::new(OwnedCapabilities { public, items })).cast())
        })
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_check_support(
    p: *mut openxcvr_unified_xcvr,
    c: i32,
    out: *mut openxcvr_unified_capability,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            let c = concept(c)?;
            capability(c, h.supports(c)?)
        })
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_list_capabilities_json(
    p: *mut openxcvr_unified_xcvr,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || {
        handle(p, |h| json::capabilities(h.standard(), &h.capabilities()?))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_check_support_json(
    p: *mut openxcvr_unified_xcvr,
    c: i32,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || {
        handle(p, |h| {
            let c = concept(c)?;
            let decision = pure::Capability {
                standard: h.standard(),
                concept: c,
                support: h.supports(c)?,
            };
            json::capabilities(h.standard(), &[decision])
        })
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_get_value_json(
    p: *mut openxcvr_unified_xcvr,
    c: i32,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || {
        handle(p, |h| {
            let result = h.get(concept(c)?)?;
            json::concept(result.concept, result.standard, &result.value)
        })
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_error_to_json(
    error: *const openxcvr_unified_error,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || {
        if error.is_null() {
            return Err(invalid("NULL error"));
        }
        Ok(json::error(&(*error.cast::<OwnedError>()).source))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_error_transport(
    error: *const openxcvr_unified_error,
    out: *mut openxcvr_unified_transport_error,
) -> i32 {
    typed(out, ptr::null_mut(), || {
        if error.is_null() {
            return Err(invalid("NULL error"));
        }
        let error = &(*error.cast::<OwnedError>()).source;
        Ok(match error.transport_detail() {
            None => openxcvr_unified_transport_error {
                kind: OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_NONE,
                write_may_have_applied: false,
            },
            Some(detail) => openxcvr_unified_transport_error {
                kind: live::transport_error_kind(detail.kind),
                write_may_have_applied: detail.write_may_have_applied,
            },
        })
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_error_free(p: *mut openxcvr_unified_error) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p.cast::<OwnedError>()));
        }
    });
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_capability_list_free(
    p: *mut openxcvr_unified_capability_list,
) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p.cast::<OwnedCapabilities>()));
        }
    });
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_string_free(p: *mut c_char) {
    swallow(|| {
        if !p.is_null() {
            drop(CString::from_raw(p));
        }
    });
}

/// Independent, caller-driven read operation; never retains a handle pointer.
pub struct openxcvr_unified_step {
    value: StepKind,
}
enum StepKind {
    Query(Box<xcvr::Step>),
    Control(controls::ControlStep),
}
fn own_step(value: xcvr::Step) -> *mut openxcvr_unified_step {
    Box::into_raw(Box::new(openxcvr_unified_step {
        value: StepKind::Query(Box::new(value)),
    }))
}
unsafe fn step<'a>(p: *mut openxcvr_unified_step) -> Result<&'a mut StepKind> {
    p.as_mut()
        .map(|s| &mut s.value)
        .ok_or_else(|| invalid("NULL step"))
}
unsafe fn query_step<'a>(p: *mut openxcvr_unified_step) -> Result<&'a mut xcvr::Step> {
    match step(p)? {
        StepKind::Query(query) => Ok(query),
        StepKind::Control(_) => Err(invalid("Control steps require finish_control.")),
    }
}
unsafe fn step_call(err: *mut *mut openxcvr_unified_error, f: impl FnOnce() -> Result<()>) -> i32 {
    typed(&mut (), err, f)
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_open(
    opts: *const openxcvr_unified_options,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || Ok(own_step(xcvr::Step::open(options(opts)?))))
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_summary(
    p: *const openxcvr_unified_xcvr,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || handle(p, |h| Ok(own_step(h.begin_summary()))))
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_latched_flags(
    p: *const openxcvr_unified_xcvr,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| Ok(own_step(h.begin_latched_flags())))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_read_area(
    p: *const openxcvr_unified_xcvr,
    a: i32,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            let a = Area::ALL
                .iter()
                .copied()
                .find(|v| area_code(v.name()) == Some(a))
                .ok_or_else(|| invalid("unknown area code"))?;
            Ok(own_step(h.begin_read_area(a)))
        })
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_get_value(
    p: *const openxcvr_unified_xcvr,
    c: i32,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| Ok(own_step(h.begin_get(concept(c)?))))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_check_support(
    p: *const openxcvr_unified_xcvr,
    c: i32,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| Ok(own_step(h.begin_supports(concept(c)?))))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_list_capabilities(
    p: *const openxcvr_unified_xcvr,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| Ok(own_step(h.begin_capabilities())))
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_step_next(
    p: *mut openxcvr_unified_step,
    out: *mut openxcvr_unified_read_request,
    done: *mut bool,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    // Capture size before resetting on failure. A finishable operation leaves
    // the request untouched, including caller extension fields.
    let status = step_call(err, || {
        if !done.is_null() {
            *done = false;
        }
        if out.is_null() || done.is_null() {
            return Err(invalid("NULL next output"));
        }
        if out.cast::<usize>().read_unaligned() < size_of::<openxcvr_unified_read_request>() {
            return Err(invalid("read request size is too small"));
        }
        let request = match step(p)? {
            StepKind::Query(query) => query.next_read(),
            StepKind::Control(control) => control.next_read(),
        }?;
        match request {
            Some(r) => {
                (*out).slave_addr = r.slave_addr;
                (*out).page = r.page;
                (*out).bank = r.bank;
                (*out).offset = r.offset;
                (*out).len = r.len;
            }
            None => *done = true,
        }
        Ok(())
    });
    if status != 0 {
        if !out.is_null() {
            // Only the size header is promised readable on a bad size.
            let size = out.cast::<usize>().read_unaligned();
            if size >= size_of::<openxcvr_unified_read_request>() {
                ptr::write_bytes(out, 0, 1);
            }
        }
        if !done.is_null() {
            *done = false;
        }
    }
    status
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_step_supply(
    p: *mut openxcvr_unified_step,
    data: *const u8,
    len: usize,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    step_call(err, || {
        if data.is_null() || len > isize::MAX as usize {
            return Err(invalid("NULL bytes or length exceeds pointer range"));
        }
        let bytes = slice::from_raw_parts(data, len);
        match step(p)? {
            StepKind::Query(query) => query.supply(bytes),
            StepKind::Control(control) => control.supply(bytes),
        }
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_step_supply_failure(
    p: *mut openxcvr_unified_step,
    message: *const c_char,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    step_call(err, || {
        let message = if message.is_null() {
            None
        } else {
            Some(
                CStr::from_ptr(message)
                    .to_str()
                    .map_err(|_| invalid("failure message is not UTF-8"))?,
            )
        };
        match step(p)? {
            StepKind::Query(query) => query.supply_failure(message),
            StepKind::Control(control) => control.supply_failure(message),
        }
    })
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_finish_open(
    p: *mut openxcvr_unified_step,
    out: *mut *mut openxcvr_unified_xcvr,
    json: *mut *mut c_char,
    len: *mut usize,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    if !out.is_null() {
        *out = ptr::null_mut();
    }
    if !json.is_null() {
        *json = ptr::null_mut();
    }
    if !len.is_null() {
        *len = 0;
    }
    let mut outcome = None;
    let status = step_call(err, || {
        if out.is_null() || json.is_null() || len.is_null() {
            return Err(invalid("NULL finish output"));
        }
        outcome = Some(query_step(p)?.finish_open()?);
        Ok(())
    });
    if status != 0 {
        return status;
    }
    match outcome.unwrap() {
        Ok(h) => {
            *out = own_handle(h);
            0
        }
        Err(e) => json_output(json, len, || Err(e)),
    }
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_finish_json(
    p: *mut openxcvr_unified_step,
    json: *mut *mut c_char,
    len: *mut usize,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    if !json.is_null() {
        *json = ptr::null_mut();
    }
    if !len.is_null() {
        *len = 0;
    }
    let mut outcome = None;
    let status = step_call(err, || {
        if json.is_null() || len.is_null() {
            return Err(invalid("NULL finish output"));
        }
        outcome = Some(query_step(p)?.finish_json()?);
        Ok(())
    });
    if status != 0 {
        return status;
    }
    json_output(json, len, || outcome.unwrap())
}
#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_step_free(p: *mut openxcvr_unified_step) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
    });
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod option_tests {
    use super::*;

    #[test]
    fn startup_option_requires_a_complete_valid_bool() {
        let mut raw = [0u8; size_of::<openxcvr_unified_options>()];
        let offset = offset_of!(openxcvr_unified_options, acknowledge_startup_interrupt);
        let base = raw.as_mut_ptr();
        let header = base.cast::<usize>();
        let p = base.cast::<openxcvr_unified_options>();
        unsafe {
            assert!(!options(ptr::null()).unwrap().acknowledge_startup_interrupt);
            header.write_unaligned(raw.len());
            assert!(!options(p).unwrap().acknowledge_startup_interrupt);
            base.add(offset).write(1);
            let enabled = options(p).unwrap();
            assert!(enabled.acknowledge_startup_interrupt);
            assert!(!enabled.assume_nearest_revision);
            header.write_unaligned(offset);
            assert!(!options(p).unwrap().acknowledge_startup_interrupt);
            header.write_unaligned(offset + 1);
            base.add(offset).write(2);
            assert_eq!(options(p).unwrap_err().kind(), ErrorKind::InvalidRequest);
        }
    }
}

#[cfg(test)]
mod lane_tests {
    use super::*;
    use xcvr::Lane;

    #[test]
    fn empty_lanes_are_present_with_null_items() {
        let mut owner = Owned::new(openxcvr_unified_readings::new());
        for c in [Concept::TxPowerDbm, Concept::TxBiasMa] {
            let value = leaf(&mut owner, c, Value::Lanes(Vec::new())).unwrap();
            owner
                .public
                .set(concept_code(c.name()).unwrap(), value)
                .unwrap();
        }
        let result = owner.into_raw();
        unsafe {
            assert!((*result).has_tx_power_dbm && (*result).has_tx_bias_ma);
            assert!((*result).tx_power_dbm.items.is_null() && (*result).tx_power_dbm.count == 0);
            assert!((*result).tx_bias_ma.items.is_null() && (*result).tx_bias_ma.count == 0);
            openxcvr_unified_readings_free(result);
        }
    }

    #[test]
    fn bad_lane_does_not_publish_partially_projected_result() {
        let bytes =
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin");
        let h =
            own_handle(xcvr::open_bytes(xcvr::Bytes::Flat(bytes), OpenOptions::default()).unwrap());
        let mut result = ptr::NonNull::dangling().as_ptr();
        let mut error = ptr::null_mut();
        // One concept is already boxed, and the next has one valid row before
        // a numeric leaf of the wrong kind. Both allocations must be dropped.
        unsafe {
            let status = read_published_area(
                h,
                &mut result,
                &mut error,
                openxcvr_unified_readings::new,
                |r, s| r.standard = s,
                openxcvr_unified_readings::set,
                |h| {
                    Ok((
                        h.standard(),
                        vec![
                            (
                                Concept::TxBiasMa,
                                Value::Lanes(vec![Lane {
                                    lane: 1,
                                    value: Value::Quantity(1.5),
                                }]),
                            ),
                            (
                                Concept::TxPowerDbm,
                                Value::Lanes(vec![
                                    Lane {
                                        lane: 1,
                                        value: Value::Dbm(Dbm::NoPower),
                                    },
                                    Lane {
                                        lane: 2,
                                        value: Value::Quantity(0.0),
                                    },
                                ]),
                            ),
                        ],
                    ))
                },
            );
            assert_eq!(status, OPENXCVR_UNIFIED_ERROR_KIND_INVALID_DATA);
            assert!(result.is_null() && !error.is_null());
            assert_eq!((*error).kind, status);
            openxcvr_unified_error_free(error);
            openxcvr_unified_close(h);
        }
    }
}
