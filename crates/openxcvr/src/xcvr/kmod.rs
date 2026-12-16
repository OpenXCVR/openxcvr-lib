//! Linux client for the optional, single-field CMIS revision ioctl.
use super::{open, ErrorKind, OpenOptions, Xcvr, XcvrError};
use openxcvr_core::Family;
use openxcvr_transports::eeprom_file::EepromFile;
use std::{
    ffi::{CStr, CString},
    fs::{File, OpenOptions as FileOptions},
    io::{self, Read},
    mem::{align_of, offset_of, size_of},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

// XCVR_IOC_CMIS_REVISION: __aligned_u64 on both native and compat ABIs.
#[repr(C, align(8))]
#[derive(Debug, Default, PartialEq, Eq)]
struct RevisionIoctl {
    binding_epoch: u64,
    serial_generation: u64,
    presence_generation: u32,
    op: u8,
    revision: u8,
    pad: [u8; 2],
    reserved: [u32; 2],
}

const QUERY: u8 = 0;
const READ: u8 = 1;
const CMIS_REVISION: libc::Ioctl = libc::_IOWR::<RevisionIoctl>(b'X' as u32, 0x13);
const _: () = {
    assert!(size_of::<RevisionIoctl>() == 32);
    assert!(align_of::<RevisionIoctl>() == 8);
    assert!(offset_of!(RevisionIoctl, binding_epoch) == 0);
    assert!(offset_of!(RevisionIoctl, serial_generation) == 8);
    assert!(offset_of!(RevisionIoctl, presence_generation) == 16);
    assert!(offset_of!(RevisionIoctl, op) == 20);
    assert!(offset_of!(RevisionIoctl, revision) == 21);
    assert!(offset_of!(RevisionIoctl, pad) == 22);
    assert!(offset_of!(RevisionIoctl, reserved) == 24);
    assert!(CMIS_REVISION as u32 == 0xc020_5813);
};

type Stamp = (u64, u64, u32);

impl RevisionIoctl {
    fn stamp(&self) -> Stamp {
        (
            self.binding_epoch,
            self.serial_generation,
            self.presence_generation,
        )
    }

    fn valid_reply(&self, op: u8) -> bool {
        self.op == op && self.pad == [0; 2] && self.reserved == [0; 2]
    }
}

struct RevisionDevice {
    file: File,
    number: (u32, u32),
    #[cfg(test)]
    script: Option<Box<Script>>,
}

#[cfg(test)]
type Script = dyn FnMut(&File, libc::Ioctl, &mut RevisionIoctl) -> io::Result<()>;

impl RevisionDevice {
    fn open(path: &Path) -> io::Result<Self> {
        // Nonblocking also prevents an unexpected FIFO at this optional path
        // from holding up the legacy open. std sets CLOEXEC.
        let file = FileOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.file_type().is_char_device() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            file,
            number: (libc::major(meta.rdev()), libc::minor(meta.rdev())),
            #[cfg(test)]
            script: None,
        })
    }

    fn matches_port(&self, dir: &File, misc_name: &CStr) -> bool {
        let mut text = String::new();
        // Require a real misc child directory, not an alias into another
        // port, and never resolve the class symlink again.
        open_child(dir, misc_name, libc::O_PATH | libc::O_DIRECTORY)
            .and_then(|child| open_child(&child, c"dev", libc::O_RDONLY))
            .and_then(|mut file| file.read_to_string(&mut text))
            .is_ok()
            && text.trim() == format!("{}:{}", self.number.0, self.number.1)
    }

    fn exchange(&mut self, arg: &mut RevisionIoctl) -> io::Result<()> {
        #[cfg(test)]
        if let Some(script) = &mut self.script {
            return script(&self.file, CMIS_REVISION, arg);
        }
        // SAFETY: the held fd stays open and the synchronous ioctl accesses
        // exactly one initialized, writable ABI struct for this request.
        match unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                CMIS_REVISION,
                arg as *mut RevisionIoctl,
            )
        } {
            0 => Ok(()),
            -1 => Err(io::Error::last_os_error()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn query(&mut self) -> io::Result<Stamp> {
        let mut arg = RevisionIoctl {
            op: QUERY,
            ..Default::default()
        };
        self.exchange(&mut arg)?;
        if !arg.valid_reply(QUERY) || arg.revision != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(arg.stamp())
    }
}

fn open_child(dir: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    // SAFETY: a live directory fd, a NUL-terminated child name, and no O_CREAT.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat returned a new, owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(super) fn open(port: u32, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    open_at(Path::new("/sys"), port, options, RevisionDevice::open)
}

fn open_at(
    sysfs: &Path,
    port: u32,
    options: OpenOptions,
    open_device: impl FnOnce(&Path) -> io::Result<RevisionDevice>,
) -> Result<Xcvr, XcvrError> {
    let name = format!("xcvr{port}");
    let port_path = sysfs.join("class/xcvr").join(&name);
    let path = port_path.join("eeprom");
    let misc_name = CString::new(name.as_str()).expect("numeric port name");
    let prepared = (|| {
        let dir = FileOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(&port_path)
            .ok()?;
        let mut device = open_device(&Path::new("/dev").join(&name)).ok()?;
        if !device.matches_port(&dir, &misc_name) {
            return None;
        }
        let stamp = device.query().ok()?;
        Some((dir, device, stamp))
    })();
    let result = (|| {
        let Some((dir, mut device, stamp)) = prepared else {
            return open::open_eeprom(&path, options);
        };
        let file = open_child(&dir, c"eeprom", libc::O_RDONLY)
            .map_err(|err| open::os_error(&path, err))?;
        let mut xcvr =
            open::open_eeprom_source(&path, EepromFile::from_file_read_only(file), options)?;
        if xcvr.standard.family == Family::Cmis
            && !xcvr.standard.assumed
            && device.matches_port(&dir, &misc_name)
            && device.query().ok() == Some(stamp)
        {
            xcvr.kmod_revision = Some(RevisionCompanion { device, stamp });
        }
        Ok(xcvr)
    })();
    result.map_err(|e| {
        XcvrError::new(
            e.kind(),
            Some(path.display().to_string()),
            format!("OpenXCVR port {port} ({}): {e}", path.display()),
        )
    })
}

pub(super) struct RevisionCompanion {
    device: RevisionDevice,
    stamp: Stamp,
}

impl RevisionCompanion {
    // Never acquire a replacement stamp or fd. A changed/unavailable binding
    // permanently disarms the companion, not the legacy EEPROM handle.
    pub(super) fn read(bound: &mut Option<Self>, expected: u8) -> Result<u8, XcvrError> {
        let mut companion = bound.take().expect("admitted companion");
        let stamp = companion.stamp;
        let mut arg = RevisionIoctl {
            binding_epoch: stamp.0,
            serial_generation: stamp.1,
            presence_generation: stamp.2,
            op: READ,
            ..Default::default()
        };
        let error = |kind, message| XcvrError::new(kind, None, message);
        if let Err(err) = companion.device.exchange(&mut arg) {
            return Err(match err.raw_os_error() {
                Some(libc::ESTALE | libc::ENODEV) => error(
                    ErrorKind::Transport,
                    format!("CMIS revision binding is stale or unavailable: {err}"),
                ),
                Some(libc::EACCES | libc::EPERM | libc::ENOTTY | libc::EOPNOTSUPP) => error(
                    ErrorKind::InvalidRequest,
                    format!("Qualified CMIS revision read unavailable: {err}"),
                ),
                code => {
                    if code.is_some() {
                        *bound = Some(companion);
                    }
                    error(
                        ErrorKind::Transport,
                        format!("CMIS revision ioctl failed: {err}"),
                    )
                }
            });
        }
        if !arg.valid_reply(READ) || arg.stamp() != stamp {
            return Err(error(
                ErrorKind::Transport,
                "Inconsistent CMIS revision ioctl response.".into(),
            ));
        }
        if arg.revision != expected {
            return Err(error(
                ErrorKind::InvalidData,
                "The supplied revision byte differs from the opened standard.".into(),
            ));
        }
        *bound = Some(companion);
        Ok(arg.revision)
    }
}

#[cfg(test)]
mod tests;
