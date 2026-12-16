//! Caller-directed Linux gpiochip access (`linux-i2c` feature, GPIO v2 UAPI).
//!
//! The chip descriptor identifies the open node; only a successful line
//! request holds lines exclusively. This is not board identity, provisioning,
//! or exclusion over any other path to the device. The caller owns those checks.

use std::ffi::CStr;
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use openxcvr_core::transports::linux_gpio::{
    ChipInfo, LineConfig, LineEvent, LineInfo, LineValues, RawLineRequest, ATTRS_MAX,
    ATTR_DEBOUNCE, ATTR_FLAGS, FLAG_EDGE_FALLING, FLAG_EDGE_RISING, FLAG_INPUT, FLAG_OUTPUT,
    GPIO_GET_CHIPINFO_IOCTL, GPIO_V2_GET_LINEINFO_IOCTL, GPIO_V2_GET_LINE_IOCTL,
    GPIO_V2_LINE_GET_VALUES_IOCTL, GPIO_V2_LINE_SET_VALUES_IOCTL, LINES_MAX, NAME_SIZE,
};

use crate::{Error, ErrorKind, Result};

/// One open GPIO chip node (not a reservation of any line).
#[derive(Debug)]
pub struct GpioChip {
    file: File,
}

impl GpioChip {
    /// Opens `path` (e.g. `/dev/gpiochip0`) read-only with close-on-exec and
    /// without following a final symlink. Calls `verify` with `fstat` metadata
    /// before any ioctl. The verifier must check that the descriptor is for the
    /// expected GPIO chip; the library does not qualify its identity. All chip
    /// ioctls use this same descriptor. No ioctl is issued by this method.
    pub fn open_verified<F>(path: impl AsRef<Path>, verify: F) -> Result<Self>
    where
        F: FnOnce(&Metadata) -> Result<()>,
    {
        let file = OpenOptions::new()
            .read(true)
            // Do not wait for a FIFO peer or acquire a controlling tty on a
            // wrong path. These flags do not set the mode of a later request fd.
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)
            .map_err(|e| map("open", e))?;
        let chip = Self { file };
        let metadata = chip.metadata().map_err(|e| map("fstat", e))?;
        verify(&metadata)?;
        Ok(chip)
    }

    /// Returns metadata for the opened chip descriptor, not its original path.
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.file.metadata()
    }

    /// Reads the chip name, label and number of lines.
    pub fn chip_info(&self) -> Result<ChipInfo> {
        self.chip_info_with(system_ioctl)
    }

    fn chip_info_with(
        &self,
        ioctl: impl FnOnce(BorrowedFd<'_>, Command<'_>) -> io::Result<()>,
    ) -> Result<ChipInfo> {
        let mut info = ChipInfo::default();
        ioctl(self.file.as_fd(), Command::ChipInfo(&mut info)).map_err(|e| map("chip info", e))?;
        Ok(info)
    }

    /// Reads current information about a chip-relative line offset. This is
    /// a snapshot, not evidence that the caller holds or can acquire the line.
    pub fn line_info(&self, offset: u32) -> Result<LineInfo> {
        self.line_info_with(offset, system_ioctl)
    }

    fn line_info_with(
        &self,
        offset: u32,
        ioctl: impl FnOnce(BorrowedFd<'_>, Command<'_>) -> io::Result<()>,
    ) -> Result<LineInfo> {
        let mut info = LineInfo {
            offset,
            ..LineInfo::default()
        };
        ioctl(self.file.as_fd(), Command::LineInfo(&mut info)).map_err(|e| map("line info", e))?;
        Ok(info)
    }

    /// Requests and configures 1 to 64 distinct line offsets. `consumer` is
    /// at most 31 bytes excluding its NUL terminator. Config and value bitmaps
    /// use the order of `offsets`, not chip line numbers. Use the kernel's flags
    /// for direction, bias, active-low, drive and edge detection and the output
    /// values attribute to set initial levels as part of the request. Leave
    /// reserved configuration fields zero; the kernel validates flag combinations.
    /// This API configures direction at acquisition and does not reconfigure it.
    ///
    /// A failed ioctl returns no handle. `EBUSY` maps to [`ErrorKind::Busy`].
    /// It is marked uncertain if any requested line has an effective input or
    /// output flag, except for single-line requests with neither edge flag
    /// enabled nor a nonzero debounce period. The first attribute of each kind
    /// matching the line index wins. Without a matching flags attribute, the
    /// default flags apply; without a matching debounce attribute, the period
    /// is zero. Requests with no direction flags on any line can reserve lines
    /// [as-is] and return retryable `Busy` on contention.
    ///
    /// Other ioctl failures set [`Error::write_may_have_applied`] whenever any
    /// requested line has an effective input or output flag. Linux 6.12.28
    /// [`linereq_create`] checks each offset, requests its descriptor, then
    /// sets its direction (and initial value for outputs) before moving on.
    /// A later offset check (`EINVAL`, mapped to [`ErrorKind::Invalid`]) or
    /// contention (`EBUSY`) can fail after an earlier line was configured.
    /// [Edge IRQ setup] and [software debounce] can return `EBUSY` after
    /// setting input direction, even without edge flags in the debounce case.
    /// [`linereq_free`] releases descriptors but does not restore direction or
    /// output level. This method does not retry the ioctl.
    ///
    /// [as-is]: https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/Documentation/userspace-api/gpio/gpio-v2-get-line-ioctl.rst?h=v6.12.28#n60
    /// [`linereq_create`]: https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/drivers/gpio/gpiolib-cdev.c?h=v6.12.28#n1792
    /// [Edge IRQ setup]: https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/drivers/gpio/gpiolib-cdev.c?h=v6.12.28#n1187
    /// [software debounce]: https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/drivers/gpio/gpiolib-cdev.c?h=v6.12.28#n1052
    /// [`linereq_free`]: https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/tree/drivers/gpio/gpiolib-cdev.c?h=v6.12.28#n1670
    pub fn request_lines(
        &self,
        offsets: &[u32],
        consumer: &CStr,
        config: LineConfig,
    ) -> Result<LineRequest> {
        self.request_lines_with(offsets, consumer, config, system_ioctl)
    }

    fn request_lines_with(
        &self,
        offsets: &[u32],
        consumer: &CStr,
        config: LineConfig,
        ioctl: impl FnOnce(BorrowedFd<'_>, Command<'_>) -> io::Result<()>,
    ) -> Result<LineRequest> {
        let label = consumer.to_bytes_with_nul();
        if !(1..=LINES_MAX).contains(&offsets.len())
            || label.len() > NAME_SIZE
            || config.num_attrs as usize > ATTRS_MAX
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                "gpiochip request: invalid line count, label length or attribute count",
            ));
        }
        if offsets
            .iter()
            .enumerate()
            .any(|(i, offset)| offsets[..i].contains(offset))
        {
            return Err(Error::new(
                ErrorKind::Invalid,
                "gpiochip request: duplicate offset",
            ));
        }
        let mut args = RawLineRequest {
            offsets: [0; LINES_MAX],
            consumer: [0; NAME_SIZE],
            config,
            num_lines: offsets.len() as u32,
            event_buffer_size: 0,
            padding: [0; 5],
            fd: -1,
        };
        args.offsets[..offsets.len()].copy_from_slice(offsets);
        args.consumer[..label.len()].copy_from_slice(label);
        ioctl(self.file.as_fd(), Command::Request(&mut args)).map_err(|e| {
            let error = map("request lines", e);
            let single_line_busy_without_edges_or_debounce = error.kind == ErrorKind::Busy
                && offsets.len() == 1
                && effective_flags(&config, 0) & (FLAG_EDGE_RISING | FLAG_EDGE_FALLING) == 0
                && effective_debounce_period(&config, 0) == 0;
            if single_line_busy_without_edges_or_debounce
                || !configures_direction(&config, offsets.len())
            {
                error
            } else {
                error.uncertain()
            }
        })?;
        if args.fd < 0 {
            return Err(Error::new(
                ErrorKind::Protocol,
                "gpiochip request: success without a request fd",
            )
            .uncertain());
        }
        // SAFETY: a successful GPIO_V2_GET_LINE_IOCTL returns a new owned
        // request descriptor in args.fd (0 is valid). No other handle owns it.
        let fd = unsafe { OwnedFd::from_raw_fd(args.fd) };
        let mask = u64::MAX >> (LINES_MAX - offsets.len());
        Ok(LineRequest { fd, mask })
    }
}

// Linux 6.12.28 gpiolib-cdev.c:1102–1114,1237–1249: for each kind,
// the first attribute matching the request index wins.
fn effective_attribute(config: &LineConfig, index: usize, id: u32) -> Option<u64> {
    config.attrs[..config.num_attrs as usize]
        .iter()
        .find(|a| a.attr.id == id && a.mask & (1 << index) != 0)
        .map(|a| a.attr.value)
}

fn effective_flags(config: &LineConfig, index: usize) -> u64 {
    effective_attribute(config, index, ATTR_FLAGS).unwrap_or(config.flags)
}

fn effective_debounce_period(config: &LineConfig, index: usize) -> u32 {
    effective_attribute(config, index, ATTR_DEBOUNCE).map_or(0, |value| {
        // The gpio_v2_line_attribute union stores the u32 in its first four bytes.
        let [a, b, c, d, ..] = value.to_ne_bytes();
        u32::from_ne_bytes([a, b, c, d])
    })
}

fn configures_direction(config: &LineConfig, num_lines: usize) -> bool {
    (0..num_lines).any(|i| effective_flags(config, i) & (FLAG_INPUT | FLAG_OUTPUT) != 0)
}

/// A successful kernel GPIO v2 line request: evidence that these lines were
/// granted exclusively when the request was created and remain reserved to
/// the live kernel request, not merely protected by an advisory lock.
///
/// The request descriptor is independent of the chip descriptor. Dropping
/// this handle closes its descriptor; the kernel releases the lines when the
/// last reference closes (including any duplicate or fork-inherited fd).
/// This is neither a liveness guarantee after chip removal nor exclusion over
/// any other lines or interfaces to the same device.
#[derive(Debug)]
pub struct LineRequest {
    fd: OwnedFd,
    mask: u64,
}

impl LineRequest {
    /// Reads the selected logical values (1 active, 0 inactive). A mask bit
    /// selects an index in the original offsets, not a chip line number.
    /// Bits outside the mask are zero in the result.
    pub fn get_values(&self, mask: u64) -> Result<u64> {
        self.get_values_with(mask, system_ioctl)
    }

    fn get_values_with(
        &self,
        mask: u64,
        ioctl: impl FnOnce(BorrowedFd<'_>, Command<'_>) -> io::Result<()>,
    ) -> Result<u64> {
        self.check_mask(mask)?;
        let mut values = LineValues { mask, bits: 0 };
        ioctl(self.as_fd(), Command::GetValues(&mut values)).map_err(|e| map("get values", e))?;
        Ok(values.bits & mask)
    }

    /// Sets the selected outputs' logical values (1 active, 0 inactive). A
    /// mask bit selects an index in the original offsets. Bits outside `mask`
    /// are ignored. A failed submitted write is marked uncertain.
    pub fn set_values(&self, mask: u64, bits: u64) -> Result<()> {
        self.set_values_with(mask, bits, system_ioctl)
    }

    fn set_values_with(
        &self,
        mask: u64,
        bits: u64,
        ioctl: impl FnOnce(BorrowedFd<'_>, Command<'_>) -> io::Result<()>,
    ) -> Result<()> {
        self.check_mask(mask)?;
        let mut values = LineValues {
            mask,
            bits: bits & mask,
        };
        ioctl(self.as_fd(), Command::SetValues(&mut values))
            .map_err(|e| map("set values", e).uncertain())
    }

    /// Reads one kernel edge record. On the default blocking request fd this
    /// can wait for an event. Borrow the fd via [`AsFd`] for readiness polling;
    /// the caller owns event consumption and scheduling. Interrupted reads
    /// (`EINTR`) are retried; short reads return [`ErrorKind::ShortTransfer`].
    pub fn read_event(&self) -> Result<LineEvent> {
        self.read_event_with(system_read_event)
    }

    fn read_event_with(
        &self,
        mut read: impl FnMut(BorrowedFd<'_>, &mut LineEvent) -> io::Result<usize>,
    ) -> Result<LineEvent> {
        let mut event = LineEvent::default();
        let len = size_of::<LineEvent>();
        let rc = loop {
            match read(self.as_fd(), &mut event) {
                // linereq_read waits for the first event before dequeueing it.
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => break result.map_err(|e| map("read event", e))?,
            }
        };
        if rc != len {
            return Err(Error::new(
                ErrorKind::ShortTransfer,
                format!("gpiochip read event: expected {len} bytes, got {rc}"),
            ));
        }
        Ok(event)
    }

    fn check_mask(&self, mask: u64) -> Result<()> {
        if mask == 0 || mask & !self.mask != 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "gpiochip values: mask must select at least one requested line and no others",
            ));
        }
        Ok(())
    }
}

impl AsFd for LineRequest {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

// Typed seam: tests inspect the same ABI arguments passed at the syscall
// boundary rather than injecting a different line ownership mechanism.
enum Command<'a> {
    ChipInfo(&'a mut ChipInfo),
    LineInfo(&'a mut LineInfo),
    Request(&'a mut RawLineRequest),
    GetValues(&'a mut LineValues),
    SetValues(&'a mut LineValues),
}

fn system_ioctl(fd: BorrowedFd<'_>, command: Command<'_>) -> io::Result<()> {
    let (request, arg): (u32, *mut libc::c_void) = match command {
        Command::ChipInfo(arg) => (GPIO_GET_CHIPINFO_IOCTL, (arg as *mut ChipInfo).cast()),
        Command::LineInfo(arg) => (GPIO_V2_GET_LINEINFO_IOCTL, (arg as *mut LineInfo).cast()),
        Command::Request(arg) => (GPIO_V2_GET_LINE_IOCTL, (arg as *mut RawLineRequest).cast()),
        Command::GetValues(arg) => (
            GPIO_V2_LINE_GET_VALUES_IOCTL,
            (arg as *mut LineValues).cast(),
        ),
        Command::SetValues(arg) => (
            GPIO_V2_LINE_SET_VALUES_IOCTL,
            (arg as *mut LineValues).cast(),
        ),
    };
    // SAFETY: the fd is borrowed for this call and each command pairs its
    // request number with a mutable, initialized argument of the ABI layout.
    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), request as _, arg) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn system_read_event(fd: BorrowedFd<'_>, event: &mut LineEvent) -> io::Result<usize> {
    // SAFETY: event is a writable, initialized, integer-only ABI record,
    // and the fd is borrowed for the call.
    let rc = unsafe {
        libc::read(
            fd.as_raw_fd(),
            (event as *mut LineEvent).cast(),
            size_of::<LineEvent>(),
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc as usize)
    }
}

fn map(op: &str, error: io::Error) -> Error {
    let kind = match error.raw_os_error() {
        Some(libc::EBUSY) => ErrorKind::Busy,
        Some(libc::EINVAL) => ErrorKind::Invalid,
        Some(libc::EACCES | libc::EPERM) => ErrorKind::PermissionDenied,
        Some(libc::ENODEV) => ErrorKind::Disconnected,
        Some(libc::ENOENT) if op == "open" => ErrorKind::Disconnected,
        Some(libc::ETIMEDOUT) => ErrorKind::Timeout,
        Some(libc::ENOTTY | libc::EOPNOTSUPP) => ErrorKind::Unsupported,
        _ => ErrorKind::Io,
    };
    Error::new(kind, format!("gpiochip {op}: {error}"))
}

#[cfg(test)]
#[path = "gpiochip_tests.rs"]
mod tests;
