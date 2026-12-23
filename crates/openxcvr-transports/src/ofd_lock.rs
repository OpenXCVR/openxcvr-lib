//! Cross-platform advisory Open File Description (OFD) and FD-bound locks.
//!
//! This module provides three layers of cooperative, fail-closed exclusion:
//!
//! 1. **Private per-UID file locks** ([`OfdLock`], [`private_lock_dir`],
//!    [`per_uid_temp_lock_dir`], [`ensure_private_dir`]): creates/verifies a
//!    private `0700` directory owned by the current effective UID (rejecting
//!    symlinks and group/world permissions via `O_NOFOLLOW` + `fstat` on Unix)
//!    and acquires an exclusive non-blocking advisory lock:
//!    - Linux: `fcntl(F_OFD_SETLK)` (`F_WRLCK`) on the open file description.
//!    - Other Unix (macOS, BSD): `flock(LOCK_EX | LOCK_NB)`.
//!    - Windows: `LockFileEx(LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY)`.
//!
//! 2. **FD-bound locks** ([`try_lock_fd`], [`unlock_fd`], [`FdLockGuard`],
//!    [`OwnedFdLock`], Unix only): acquires an exclusive non-blocking OFD lock
//!    directly on an already-opened descriptor (such as a character device node
//!    or lock file descriptor) without re-opening by path.
//!
//! 3. **Administrator-provisioned shared-inode OFD locks**
//!    ([`SharedInodePolicy`], [`SharedInodeGuard`], Linux x86_64): byte-range
//!    OFD exclusion keyed by character-device `(major, minor)` over one
//!    administrator-provisioned regular file with pinned `(uid, gid, mode, dev, ino)`.
//!
//! # POSIX inode lock discipline
//!
//! Active lock files are **never unlinked** on acquisition or drop. Unlinking a
//! lock file while a process holds (or is releasing) a lock on that inode lets
//! another process create a new inode at the same pathname and acquire an
//! independent lock concurrently, breaking mutual exclusion. Lock files remain
//! in their private directory and are reused across opens; locks release
//! automatically when the last descriptor referencing the open file description
//! closes (or on explicit [`unlock_fd`] for borrowed descriptors).
//!
//! # Fork safety
//!
//! Advisory locks attach to the underlying open file description. Dropping an
//! [`OfdLock`] or [`OwnedFdLock`] closes only that handle's descriptor (so a
//! forked child closing an inherited descriptor never unlocks the parent).
//! Dropping an [`FdLockGuard`] explicitly unlocks only when
//! [`FdLockGuard::is_creator_process`] is true.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use crate::unix_errno::{self, Context as ErrnoContext};
use crate::{Error, ErrorKind, Result};

/// Returns the default private per-UID lock directory for cooperative file locks.
///
/// On Unix:
/// - If `XDG_RUNTIME_DIR` is set and non-empty, validates that it is an
///   absolute, existing, non-symlink directory owned by the effective UID with
///   no group/world permissions (`mode & 0o077 == 0`), and ensures
///   `$XDG_RUNTIME_DIR/openxcvr/locks` exists with mode `0700` (failing closed
///   with [`ErrorKind::PermissionDenied`] if `XDG_RUNTIME_DIR` or either child
///   fails validation; never silently falls back to `/tmp`).
/// - If `XDG_RUNTIME_DIR` is unset or empty, falls back to
///   [`per_uid_temp_lock_dir`] (`/tmp/openxcvr-locks-<euid>`, verified `0700`).
///
/// On non-Unix platforms, creates and returns `<temp_dir>/openxcvr-locks`.
pub fn private_lock_dir() -> Result<PathBuf> {
    #[cfg(unix)]
    {
        if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            let xdg_path = PathBuf::from(xdg);
            if !xdg_path.is_absolute() {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    "XDG_RUNTIME_DIR must be an absolute path",
                ));
            }
            let xdg_dir = verify_existing_private_dir(&xdg_path, "XDG_RUNTIME_DIR")?;
            let openxcvr_dir = open_or_create_private_subdir(&xdg_dir, "openxcvr")?;
            let _locks_dir = open_or_create_private_subdir(&openxcvr_dir, "locks")?;
            return Ok(xdg_path.join("openxcvr").join("locks"));
        }
        per_uid_temp_lock_dir()
    }
    #[cfg(not(unix))]
    {
        let dir = std::env::temp_dir().join("openxcvr-locks");
        ensure_private_dir(&dir)?;
        Ok(dir)
    }
}

/// Returns the path of the per-UID lock directory under `/tmp` without creating
/// or touching the filesystem.
#[cfg(unix)]
pub(crate) fn per_uid_temp_lock_dir_path() -> PathBuf {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/openxcvr-locks-{uid}"))
}

/// Returns a private per-UID lock directory under the system temp directory,
/// independent of `XDG_RUNTIME_DIR`.
///
/// On Unix, creates (with mode `0700`) and verifies `/tmp/openxcvr-locks-<euid>`
/// using `O_NOFOLLOW | O_DIRECTORY` + `fstat` ownership and mode checks.
/// On non-Unix platforms, creates and returns `<temp_dir>/openxcvr-locks`.
pub fn per_uid_temp_lock_dir() -> Result<PathBuf> {
    #[cfg(unix)]
    {
        let dir = per_uid_temp_lock_dir_path();
        ensure_private_dir(&dir)?;
        Ok(dir)
    }
    #[cfg(not(unix))]
    {
        let dir = std::env::temp_dir().join("openxcvr-locks");
        ensure_private_dir(&dir)?;
        Ok(dir)
    }
}

/// Ensures `dir` exists as a private directory owned by the current effective
/// user with no group or world access.
///
/// On Unix, creates `dir` with mode `0700` if absent, opens it with
/// `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, and verifies via `fstat`
/// that it is a directory owned by `geteuid()` with `mode & 0o077 == 0`.
/// Rejects symlinks, non-directories, foreign owners, and group/world-accessible
/// directories with [`ErrorKind::PermissionDenied`].
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let _ = open_or_create_private_dir(dir)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::new(ErrorKind::Io, format!("advisory lock directory: {e}")))?;
        let md = std::fs::metadata(dir)
            .map_err(|e| Error::new(ErrorKind::Io, format!("advisory lock directory: {e}")))?;
        if !md.is_dir() {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "advisory lock path is not a directory",
            ));
        }
        Ok(())
    }
}

/// RAII handle for an advisory exclusive lock on a lock file in a private
/// lock directory.
///
/// Dropping the guard closes its open descriptor without unlinking the lock
/// file (see module docs on POSIX inode lock discipline).
#[derive(Debug)]
pub struct OfdLock {
    #[cfg_attr(not(any(unix, windows)), allow(dead_code))]
    file: File,
    #[cfg(unix)]
    creator_pid: libc::pid_t,
}

impl OfdLock {
    /// Acquires an exclusive non-blocking advisory lock on `name` inside `dir`.
    ///
    /// `name` must be a single filename component (no path separators, NULs,
    /// `.`, or `..`). On Unix, `dir` is verified/created as a private `0700`
    /// directory owned by the effective UID, and `name` is opened via
    /// `openat(dir_fd, name, O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0o600)`
    /// and verified to be a regular file owned by `geteuid()` with
    /// `mode & 0o077 == 0`.
    ///
    /// Returns [`ErrorKind::Busy`] if another open file description already
    /// holds the lock, or [`ErrorKind::PermissionDenied`] if `dir` or `name`
    /// fails ownership, mode, or symlink checks.
    pub fn acquire_in_dir(dir: &Path, name: &str) -> Result<Self> {
        validate_lock_filename(name)?;
        #[cfg(unix)]
        {
            let dir_file = open_or_create_private_dir(dir)?;
            let c_name = std::ffi::CString::new(name.as_bytes())
                .map_err(|_| Error::new(ErrorKind::Invalid, "NUL byte in lock filename"))?;
            let flags = libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            // SAFETY: dir_file is an open directory fd; c_name is NUL-terminated;
            // mode is promoted to c_uint for variadic openat across Linux/macOS/BSD.
            let fd = unsafe {
                libc::openat(
                    dir_file.as_raw_fd(),
                    c_name.as_ptr(),
                    flags,
                    0o600 as libc::c_uint,
                )
            };
            if fd < 0 {
                let err = io::Error::last_os_error();
                return Err(map_unix_open_error("advisory lock file", err));
            }
            // SAFETY: fd is a freshly opened owned descriptor.
            let file = unsafe { File::from_raw_fd(fd) };
            let md = file
                .metadata()
                .map_err(|e| Error::new(ErrorKind::Io, format!("advisory lock file fstat: {e}")))?;
            // SAFETY: geteuid has no preconditions.
            let uid = unsafe { libc::geteuid() };
            // Reject non-regular files, foreign owners, hardlinks (which could
            // alias an inode outside the verified 0700 directory), and
            // world-writable files. For legacy single-linked files owned by the
            // current UID inside this verified 0700 directory (for example,
            // 0644/0664 lock files left by earlier releases), tighten the open
            // inode in place to 0600 without unlinking.
            if !md.file_type().is_file()
                || md.uid() != uid
                || md.nlink() != 1
                || md.mode() & 0o002 != 0
            {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    "unsafe advisory lock file (non-regular, hardlinked, wrong owner, or world-writable)",
                ));
            }
            if md.mode() & 0o077 != 0 {
                // SAFETY: file is an open descriptor owned by this process.
                if unsafe { libc::fchmod(file.as_raw_fd(), 0o600 as libc::mode_t) } != 0 {
                    return Err(map_unix_open_error(
                        "advisory lock file chmod",
                        io::Error::last_os_error(),
                    ));
                }
            }
            try_lock_fd(file.as_fd())?;
            Ok(Self {
                file,
                // SAFETY: getpid has no preconditions and is async-signal-safe.
                creator_pid: unsafe { libc::getpid() },
            })
        }
        #[cfg(windows)]
        {
            ensure_private_dir(dir)?;
            let path = dir.join(name);
            let file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&path)
                .map_err(|e| Error::new(ErrorKind::Io, format!("advisory lock file: {e}")))?;
            try_lock_windows(&file, &path)?;
            Ok(Self { file })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (dir, name);
            Err(Error::new(
                ErrorKind::Unsupported,
                "advisory file locks are not supported on this platform",
            ))
        }
    }

    /// Acquires an exclusive advisory lock for `key` inside [`private_lock_dir`]
    /// using the default `"openxcvr"` filename prefix.
    ///
    /// Existing paths in `key` are canonicalized so symlinks and relative
    /// aliases map to the same lock file; absent paths retain their raw key.
    pub fn acquire_key(key: &OsStr) -> Result<Self> {
        let dir = private_lock_dir()?;
        Self::acquire_key_in_dir(&dir, "openxcvr", key)
    }

    /// Acquires an exclusive advisory lock for `key` inside `dir` with
    /// filename `{prefix}-{fnv1a64(canonical_key):016x}.lock`.
    ///
    /// `prefix` must be non-empty ASCII alphanumeric, `-`, or `_`.
    pub fn acquire_key_in_dir(dir: &Path, prefix: &str, key: &OsStr) -> Result<Self> {
        let name = key_lock_filename(prefix, key)?;
        Self::acquire_in_dir(dir, &name)
    }

    /// Returns `true` when called in the process that acquired this lock.
    ///
    /// Async-signal-safe and allocation-free on Unix. A `false` result means
    /// the descriptor was inherited across `fork` and the child must not treat
    /// the guarded device as exclusively owned.
    #[must_use]
    pub fn is_creator_process(&self) -> bool {
        #[cfg(unix)]
        {
            // SAFETY: getpid has no preconditions and is async-signal-safe.
            unsafe { libc::getpid() == self.creator_pid }
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn try_clone_file(&self) -> io::Result<File> {
        self.file.try_clone()
    }
}

#[cfg(unix)]
impl AsFd for OfdLock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

#[cfg(unix)]
impl AsRawFd for OfdLock {
    fn as_raw_fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsHandle for OfdLock {
    fn as_handle(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        self.file.as_handle()
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsRawHandle for OfdLock {
    fn as_raw_handle(&self) -> std::os::windows::io::RawHandle {
        self.file.as_raw_handle()
    }
}

/// Acquires a non-blocking exclusive advisory lock directly on an already-open
/// descriptor without re-opening by path.
///
/// On Linux this uses `fcntl(F_OFD_SETLK)` with `F_WRLCK` over the entire file
/// (`l_start = 0, l_len = 0`), binding the lock to the open file description
/// rather than the process. On other Unix platforms this uses
/// `flock(LOCK_EX | LOCK_NB)`.
///
/// Returns [`ErrorKind::Busy`] when another open file description holds a
/// conflicting lock, [`ErrorKind::Invalid`] when `fd` is invalid or not open
/// for writing (`EBADF`), or [`ErrorKind::PermissionDenied`] on `EPERM`.
#[cfg(unix)]
pub fn try_lock_fd(fd: BorrowedFd<'_>) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        try_lock_fd_range(fd, 0, 0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: fd is borrowed and live for the duration of this call.
        if unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        Err(map_unix_lock_error("flock advisory lock", err))
    }
}

/// Like [`try_lock_fd`], over the single byte at `offset`, so that several independent
/// resources behind one descriptor can be locked separately. A whole-file lock conflicts
/// with every byte. The lock ends when the open file description closes.
#[cfg(target_os = "linux")]
pub(crate) fn try_lock_fd_byte(fd: BorrowedFd<'_>, offset: u32) -> Result<()> {
    try_lock_fd_range(fd, offset.into(), 1)
}

#[cfg(target_os = "linux")]
fn try_lock_fd_range(fd: BorrowedFd<'_>, start: i64, len: i64) -> Result<()> {
    let mut lock = libc::flock {
        l_type: libc::F_WRLCK as _,
        l_whence: libc::SEEK_SET as _,
        l_start: start as _,
        l_len: len as _,
        l_pid: 0,
    };
    // SAFETY: fd is borrowed and live for the duration of this call; lock is initialized.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_OFD_SETLK, &mut lock) } == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    Err(map_unix_lock_error("OFD lock", err))
}

/// Probes whether another open file description currently holds a conflicting
/// lock on `fd` via `fcntl(F_OFD_GETLK)` without acquiring or modifying any
/// lock. Works on `O_RDONLY` descriptors.
#[cfg(all(target_os = "linux", any(feature = "hid", feature = "linux-i2c", test)))]
pub(crate) fn probe_fd_locked(fd: BorrowedFd<'_>) -> Result<bool> {
    let mut lock = libc::flock {
        l_type: libc::F_WRLCK as _,
        l_whence: libc::SEEK_SET as _,
        l_start: 0,
        l_len: 0,
        // Linux requires l_pid == 0 on input for F_OFD_GETLK.
        l_pid: 0,
    };
    // SAFETY: fd is borrowed and live for the duration of this call; lock is initialized.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_OFD_GETLK, &mut lock) } != 0 {
        let err = io::Error::last_os_error();
        return Err(map_unix_lock_error("OFD lock probe", err));
    }
    Ok(lock.l_type != libc::F_UNLCK as _)
}

/// Probes whether an advisory lock for `key` inside `dir` (matching
/// [`OfdLock::acquire_key_in_dir`]) is currently held, strictly read-only.
///
/// Never creates `dir`, never creates a lock file, never runs `fchmod`, and
/// never acquires a lock:
/// - If `dir` or the lock file does not exist (`ENOENT`), returns `Ok(false)`.
/// - If both exist, verifies private-directory and lock-file ownership/mode
///   (failing closed on symlinks, foreign owners, hardlinks, group/world
///   directory permissions, or a world-writable lock file), opens the lock file
///   `O_RDONLY | O_NOFOLLOW | O_CLOEXEC`, and queries `F_OFD_GETLK`.
#[cfg(all(target_os = "linux", any(feature = "hid", feature = "linux-i2c", test)))]
pub(crate) fn probe_key_in_dir(dir: &Path, prefix: &str, key: &OsStr) -> Result<bool> {
    let name = key_lock_filename(prefix, key)?;
    validate_lock_filename(&name)?;

    let c_dir = std::ffi::CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| Error::new(ErrorKind::Invalid, "NUL byte in lock directory path"))?;
    let dir_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: c_dir is NUL-terminated.
    let dir_fd = unsafe { libc::open(c_dir.as_ptr(), dir_flags) };
    if dir_fd < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(false);
        }
        return Err(map_unix_open_error("advisory lock directory", err));
    }
    // SAFETY: dir_fd is a freshly opened owned descriptor.
    let dir_file = unsafe { File::from_raw_fd(dir_fd) };
    verify_private_dir_fd(&dir_file, "advisory lock directory")?;

    let c_name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| Error::new(ErrorKind::Invalid, "NUL byte in lock filename"))?;
    let file_flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: dir_file is an open directory fd; c_name is NUL-terminated.
    let fd = unsafe { libc::openat(dir_file.as_raw_fd(), c_name.as_ptr(), file_flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(false);
        }
        return Err(map_unix_open_error("advisory lock file", err));
    }
    // SAFETY: fd is a freshly opened owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    let md = file
        .metadata()
        .map_err(|e| Error::new(ErrorKind::Io, format!("advisory lock file fstat: {e}")))?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !md.file_type().is_file() || md.uid() != uid || md.nlink() != 1 || md.mode() & 0o002 != 0 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "unsafe advisory lock file (non-regular, hardlinked, wrong owner, or world-writable)",
        ));
    }
    probe_fd_locked(file.as_fd())
}

/// Releases an advisory lock previously acquired on `fd` via [`try_lock_fd`].
#[cfg(unix)]
pub fn unlock_fd(fd: BorrowedFd<'_>) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let mut lock = libc::flock {
            l_type: libc::F_UNLCK as _,
            l_whence: libc::SEEK_SET as _,
            l_start: 0,
            l_len: 0,
            l_pid: 0,
        };
        // SAFETY: fd is borrowed and live for the duration of this call; lock is initialized.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_OFD_SETLK, &mut lock) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        Err(map_unix_lock_error("OFD unlock", err))
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: fd is borrowed and live for the duration of this call.
        if unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_UN) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        Err(map_unix_lock_error("flock advisory unlock", err))
    }
}

/// RAII guard holding an advisory FD-bound lock on a borrowed descriptor.
///
/// On drop, calls [`unlock_fd`] only when [`Self::is_creator_process`] is
/// `true`, preventing a forked child from releasing the parent's OFD lock.
#[cfg(unix)]
#[derive(Debug)]
pub struct FdLockGuard<'fd> {
    fd: BorrowedFd<'fd>,
    creator_pid: libc::pid_t,
}

#[cfg(unix)]
impl<'fd> FdLockGuard<'fd> {
    /// Acquires a non-blocking exclusive advisory lock on `fd` and returns an
    /// RAII guard that unlocks it on drop in the creator process.
    pub fn acquire(fd: BorrowedFd<'fd>) -> Result<Self> {
        try_lock_fd(fd)?;
        Ok(Self {
            fd,
            // SAFETY: getpid has no preconditions and is async-signal-safe.
            creator_pid: unsafe { libc::getpid() },
        })
    }

    /// Returns `true` when called in the process that acquired this lock.
    #[must_use]
    pub fn is_creator_process(&self) -> bool {
        // SAFETY: getpid has no preconditions and is async-signal-safe.
        unsafe { libc::getpid() == self.creator_pid }
    }
}

#[cfg(unix)]
impl Drop for FdLockGuard<'_> {
    fn drop(&mut self) {
        if self.is_creator_process() {
            let _ = unlock_fd(self.fd);
        }
    }
}

/// RAII guard owning a file descriptor locked with [`try_lock_fd`].
///
/// Dropping this guard closes the owned descriptor without issuing an explicit
/// unlock, so an inherited descriptor closed in a forked child never unlocks
/// the parent's OFD lock. Call [`Self::into_inner`] to unlock and reclaim the
/// underlying [`OwnedFd`].
#[cfg(unix)]
#[derive(Debug)]
pub struct OwnedFdLock {
    fd: Option<OwnedFd>,
    creator_pid: libc::pid_t,
}

#[cfg(unix)]
impl OwnedFdLock {
    /// Acquires a non-blocking exclusive advisory lock on `fd` and takes
    /// ownership of the descriptor for the lifetime of the lock.
    pub fn acquire(fd: OwnedFd) -> Result<Self> {
        try_lock_fd(fd.as_fd())?;
        Ok(Self {
            fd: Some(fd),
            // SAFETY: getpid has no preconditions and is async-signal-safe.
            creator_pid: unsafe { libc::getpid() },
        })
    }

    /// Returns `true` when called in the process that acquired this lock.
    #[must_use]
    pub fn is_creator_process(&self) -> bool {
        // SAFETY: getpid has no preconditions and is async-signal-safe.
        unsafe { libc::getpid() == self.creator_pid }
    }

    /// Unlocks the descriptor (when called in the creator process) and returns
    /// the owned descriptor without closing it.
    pub fn into_inner(mut self) -> OwnedFd {
        let fd = self
            .fd
            .take()
            .expect("OwnedFdLock always holds an OwnedFd until into_inner");
        if self.is_creator_process() {
            let _ = unlock_fd(fd.as_fd());
        }
        fd
    }
}

#[cfg(unix)]
impl Drop for OwnedFdLock {
    fn drop(&mut self) {
        // Close-only release (matching `OfdLock`): dropping `self.fd` closes
        // only this handle's descriptor without issuing an explicit unlock, so
        // an inherited descriptor closed in a forked child never unlocks the
        // parent's OFD lock, while closing the last descriptor for the open
        // file description releases the lock automatically.
        drop(self.fd.take());
    }
}

#[cfg(unix)]
impl AsFd for OwnedFdLock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd
            .as_ref()
            .expect("OwnedFdLock always holds an OwnedFd")
            .as_fd()
    }
}

#[cfg(unix)]
impl AsRawFd for OwnedFdLock {
    fn as_raw_fd(&self) -> RawFd {
        self.fd
            .as_ref()
            .expect("OwnedFdLock always holds an OwnedFd")
            .as_raw_fd()
    }
}

fn validate_lock_filename(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(Error::new(
            ErrorKind::Invalid,
            "lock filename must be a single path component",
        ));
    }
    Ok(())
}

pub(crate) fn key_lock_filename(prefix: &str, key: &OsStr) -> Result<String> {
    validate_lock_prefix(prefix)?;
    let canonical = std::fs::canonicalize(Path::new(key)).unwrap_or_else(|_| PathBuf::from(key));
    Ok(format!(
        "{prefix}-{:016x}.lock",
        fnv1a64(canonical.as_os_str().as_encoded_bytes())
    ))
}

fn validate_lock_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::new(
            ErrorKind::Invalid,
            "lock prefix must be non-empty ASCII alphanumeric, '-', or '_'",
        ));
    }
    Ok(())
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(unix)]
fn verify_private_dir_fd(dir: &File, label: &str) -> Result<()> {
    let md = dir
        .metadata()
        .map_err(|e| Error::new(ErrorKind::Io, format!("{label} fstat: {e}")))?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !md.file_type().is_dir() || md.uid() != uid || md.mode() & 0o077 != 0 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("unsafe {label}: must be a 0700 directory owned by current UID"),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_existing_private_dir(path: &Path, label: &str) -> Result<File> {
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| Error::new(ErrorKind::Invalid, format!("NUL byte in {label}")))?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: c_path is NUL-terminated.
    let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("unsafe {label}: {err}"),
        ));
    }
    // SAFETY: fd is a freshly opened owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    verify_private_dir_fd(&file, label)?;
    Ok(file)
}

#[cfg(unix)]
fn open_or_create_private_dir(dir: &Path) -> Result<File> {
    if let Err(err) = std::fs::DirBuilder::new().mode(0o700).create(dir) {
        if err.kind() != io::ErrorKind::AlreadyExists {
            return Err(map_unix_open_error("advisory lock directory", err));
        }
    }
    let c_path = std::ffi::CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| Error::new(ErrorKind::Invalid, "NUL byte in lock directory path"))?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: c_path is NUL-terminated.
    let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return Err(map_unix_open_error("advisory lock directory", err));
    }
    // SAFETY: fd is a freshly opened owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    verify_private_dir_fd(&file, "advisory lock directory")?;
    Ok(file)
}

#[cfg(unix)]
fn open_or_create_private_subdir(parent: &File, name: &str) -> Result<File> {
    let c_name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| Error::new(ErrorKind::Invalid, "NUL byte in lock subdirectory"))?;
    // SAFETY: parent is an open directory fd; c_name is NUL-terminated.
    if unsafe { libc::mkdirat(parent.as_raw_fd(), c_name.as_ptr(), 0o700 as libc::mode_t) } != 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::AlreadyExists {
            return Err(map_unix_open_error("advisory lock subdirectory", err));
        }
    }
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: parent is an open directory fd; c_name is NUL-terminated.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), c_name.as_ptr(), flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return Err(map_unix_open_error("advisory lock subdirectory", err));
    }
    // SAFETY: fd is a freshly opened owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    verify_private_dir_fd(&file, "advisory lock subdirectory")?;
    Ok(file)
}

#[cfg(unix)]
fn map_unix_open_error(label: &str, err: io::Error) -> Error {
    let kind = unix_errno::map_error_kind(&err, ErrnoContext::LockOpen);
    Error::new(kind, format!("{label}: {err}"))
}

#[cfg(unix)]
fn map_unix_lock_error(label: &str, err: io::Error) -> Error {
    if err.kind() == io::ErrorKind::WouldBlock {
        return Error::new(ErrorKind::Busy, format!("{label} held: {err}"));
    }
    let kind = match err.raw_os_error() {
        Some(libc::EAGAIN | libc::EACCES) => ErrorKind::Busy,
        Some(libc::EBADF | libc::EINVAL) => ErrorKind::Invalid,
        _ => unix_errno::map_error_kind(&err, ErrnoContext::Claim),
    };
    Error::new(kind, format!("{label}: {err}"))
}

#[cfg(windows)]
fn try_lock_windows(file: &File, path: &Path) -> Result<()> {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut std::ffi::c_void,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            file: *mut std::ffi::c_void,
            flags: u32,
            reserved: u32,
            low: u32,
            high: u32,
            overlapped: *mut Overlapped,
        ) -> i32;
    }
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const ERROR_LOCK_VIOLATION: i32 = 33;

    let mut overlapped = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        event: std::ptr::null_mut(),
    };
    // SAFETY: the handle is owned by `file`; `overlapped` outlives the call.
    let acquired = unsafe {
        LockFileEx(
            file.as_raw_handle() as *mut _,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if acquired != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
        Err(Error::new(
            ErrorKind::Busy,
            format!("device is held by another process (lock {:?})", path),
        ))
    } else {
        Err(Error::new(ErrorKind::Io, format!("advisory lock: {error}")))
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod shared_inode {
    use std::ffi::{CString, OsStr};
    use std::fs::File;
    use std::io;
    use std::mem;
    use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use crate::{Error, ErrorKind, Result};

    /// Trusted administrator-supplied *exact* metadata for a shared OFD lock
    /// file; no values are inferred from the current user or repaired at
    /// runtime. Extended POSIX ACLs are not supported by this primitive; a
    /// provisioned group/mode may grant multiple UIDs.
    #[derive(Clone, Copy, Debug)]
    pub struct SharedInodePolicy {
        /// Exact UID owning the lock file's parent directory.
        pub directory_uid: u32,
        /// Exact GID owning the lock file's parent directory.
        pub directory_gid: u32,
        /// Exact permission bits (`mode & 0o7777`) of the parent directory.
        pub directory_mode: u32,
        /// Device ID (`st_dev`) of the parent directory.
        pub directory_dev: u64,
        /// Inode number (`st_ino`) of the parent directory.
        pub directory_ino: u64,
        /// Exact UID owning the shared lock file.
        pub file_uid: u32,
        /// Exact GID owning the shared lock file.
        pub file_gid: u32,
        /// Exact permission bits (`mode & 0o7777`) of the shared lock file.
        pub file_mode: u32,
        /// Recorded at provisioning; prevents an identically permissioned new
        /// inode from forming a second, independent namespace while old guards
        /// exist.
        pub file_dev: u64,
        /// Inode number (`st_ino`) of the shared lock file.
        pub file_ino: u64,
    }

    /// RAII guard holding a byte-range OFD lock on an administrator-provisioned
    /// shared lock inode keyed by a character device's `(major, minor)`.
    pub struct SharedInodeGuard {
        // Each acquire opens afresh; dup() would share an OFD and not contend.
        pub(super) file: File,
        creator_pid: libc::pid_t,
    }

    impl SharedInodeGuard {
        /// Acquires the byte-range OFD lock corresponding to `device`'s
        /// `(major, minor)` device number inside the administrator-provisioned
        /// file at `path`.
        ///
        /// `device` must already be open and retained by the future session.
        /// No pathname is consulted for the device or synthesized for the lock.
        pub fn acquire(
            device: BorrowedFd<'_>,
            path: &Path,
            policy: &SharedInodePolicy,
        ) -> Result<Self> {
            if mem::size_of::<libc::off_t>() != 8 {
                return Err(setup("64-bit off_t required"));
            }
            let mut stat: libc::stat = unsafe { mem::zeroed() };
            if unsafe { libc::fstat(device.as_raw_fd(), &mut stat) } != 0 {
                return Err(io_error("device fstat", io::Error::last_os_error()));
            }
            if stat.st_mode & libc::S_IFMT != libc::S_IFCHR {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "device fd is not a character device",
                ));
            }
            let major = ((stat.st_rdev >> 8) & 0xfff) | ((stat.st_rdev >> 32) & !0xfff);
            let minor = (stat.st_rdev & 0xff) | ((stat.st_rdev >> 12) & !0xff);
            let offset = range(major, minor)?;
            let (parent, name) = path
                .parent()
                .zip(path.file_name())
                .filter(|(parent, name)| {
                    parent.is_absolute() && *name != OsStr::new(".") && *name != OsStr::new("..")
                })
                .ok_or_else(|| setup("lock path must be an absolute file path"))?;
            // All ancestors are opened one component at a time: O_NOFOLLOW also
            // refuses intermediate symlinks. No writable ancestor for other UIDs;
            // root-owned sticky /tmp is permitted for a private test directory.
            let dir = open_parent(parent)?;
            let md = dir
                .metadata()
                .map_err(|e| io_error("lock parent fstat", e))?;
            if !md.file_type().is_dir()
                || md.uid() != policy.directory_uid
                || md.gid() != policy.directory_gid
                || md.mode() & 0o7777 != policy.directory_mode
                || md.mode() & 0o022 != 0
                || md.nlink() < 2
                || md.dev() != policy.directory_dev
                || md.ino() != policy.directory_ino
            {
                return Err(setup("untrusted lock parent metadata"));
            }
            reject_acl(&dir, "lock parent")?;
            let file = openat(
                dir.as_raw_fd(),
                name,
                libc::O_RDWR | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                "shared lock file",
            )?;
            validate_file(&dir, &file, name, policy)?;
            let mut lock = libc::flock {
                l_type: libc::F_WRLCK as i16,
                l_whence: libc::SEEK_SET as i16,
                l_start: offset,
                l_len: 1,
                l_pid: 0,
            };
            if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &mut lock) } != 0 {
                let e = io::Error::last_os_error();
                return Err(
                    if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) {
                        Error::new(ErrorKind::Busy, format!("shared OFD range held: {e}"))
                    } else {
                        io_error("shared OFD lock unavailable", e)
                    },
                );
            }
            validate_file(&dir, &file, name, policy)?;
            let current = open_parent(parent)?;
            let now = current
                .metadata()
                .map_err(|e| io_error("parent recheck", e))?;
            if now.dev() != policy.directory_dev || now.ino() != policy.directory_ino {
                return Err(setup("shared lock parent replaced"));
            }
            Ok(Self {
                file,
                creator_pid: unsafe { libc::getpid() },
            })
        }

        /// Returns `true` when called in the process that acquired this lock.
        ///
        /// An integrating transport MUST check this before each bus/report action.
        /// The check uses no allocator: in a multithreaded parent's forked child,
        /// only async-signal-safe functions are allowed before exec or _exit.
        /// A false result means the child must not use the inherited transport;
        /// it may only close its inherited descriptors or exit. Do not construct
        /// an owned Error in that child before exec.
        #[must_use]
        pub fn is_creator_process(&self) -> bool {
            // SAFETY: getpid has no preconditions and is async-signal-safe.
            unsafe { libc::getpid() == self.creator_pid }
        }
    }

    impl std::os::fd::AsFd for SharedInodeGuard {
        fn as_fd(&self) -> BorrowedFd<'_> {
            std::os::fd::AsFd::as_fd(&self.file)
        }
    }

    impl AsRawFd for SharedInodeGuard {
        fn as_raw_fd(&self) -> std::os::fd::RawFd {
            self.file.as_raw_fd()
        }
    }

    fn open_parent(parent: &Path) -> Result<File> {
        let mut dir = open_root()?;
        let root = dir.metadata().map_err(|e| io_error("root fstat", e))?;
        if root.uid() != 0 || root.mode() & 0o022 != 0 {
            return Err(setup("untrusted root directory"));
        }
        reject_acl(&dir, "root directory")?;
        let components: Vec<_> = parent.components().skip(1).collect();
        for (index, component) in components.iter().enumerate() {
            use std::path::Component;
            let Component::Normal(part) = component else {
                return Err(setup("non-normal lock directory component"));
            };
            let next = openat(
                dir.as_raw_fd(),
                part,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                "lock directory",
            )?;
            let md = next
                .metadata()
                .map_err(|e| io_error("lock directory fstat", e))?;
            if !md.file_type().is_dir() {
                return Err(setup("non-directory lock path component"));
            }
            if index + 1 != components.len() {
                // Only root may own an ancestor. A sticky root-owned /tmp
                // can contain a separately trusted non-writable parent.
                let trusted =
                    md.uid() == 0 && (md.mode() & 0o022 == 0 || md.mode() & 0o1777 == 0o1777);
                if !trusted {
                    return Err(setup("untrusted lock directory ancestor"));
                }
            }
            reject_acl(&next, "lock directory ancestor")?;
            dir = next;
        }
        Ok(dir)
    }

    pub(super) fn range(major: u64, minor: u64) -> Result<libc::off_t> {
        if major > 4095 || minor > 1_048_575 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "device number outside 12/20-bit OFD range",
            ));
        }
        let value = major
            .checked_shl(20)
            .and_then(|m| m.checked_add(minor))
            .and_then(|v| v.checked_add(1))
            .and_then(|v| i64::try_from(v).ok())
            .ok_or_else(|| setup("OFD offset overflow"))?;
        Ok(value - 1)
    }

    fn open_root() -> Result<File> {
        openat(
            libc::AT_FDCWD,
            OsStr::new("/"),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            "root",
        )
    }
    fn openat(dir: i32, name: &OsStr, flags: i32, label: &str) -> Result<File> {
        let name = CString::new(name.as_bytes()).map_err(|_| setup("NUL in lock path"))?;
        let fd = unsafe { libc::openat(dir, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io_error(label, io::Error::last_os_error()));
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
    fn validate_file(
        dir: &File,
        file: &File,
        name: &OsStr,
        policy: &SharedInodePolicy,
    ) -> Result<()> {
        let md = file
            .metadata()
            .map_err(|e| io_error("shared lock fstat", e))?;
        if !md.file_type().is_file()
            || md.uid() != policy.file_uid
            || md.gid() != policy.file_gid
            || md.mode() & 0o7777 != policy.file_mode
            || md.nlink() != 1
            || md.mode() & 0o002 != 0
            || md.dev() != policy.file_dev
            || md.ino() != policy.file_ino
        {
            return Err(setup("untrusted shared lock file metadata"));
        }
        reject_acl(file, "shared lock file")?;
        let name = CString::new(name.as_bytes()).map_err(|_| setup("NUL in lock name"))?;
        let mut stat: libc::stat = unsafe { mem::zeroed() };
        if unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io_error(
                "shared lock path lookup",
                io::Error::last_os_error(),
            ));
        }
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG
            || stat.st_dev != md.dev()
            || stat.st_ino != md.ino()
        {
            return Err(setup("shared lock inode changed or path is a symlink"));
        }
        Ok(())
    }
    fn reject_acl(file: &File, label: &str) -> Result<()> {
        for key in [
            b"system.posix_acl_access\0".as_slice(),
            b"system.posix_acl_default\0".as_slice(),
        ] {
            let rc = unsafe {
                libc::fgetxattr(
                    file.as_raw_fd(),
                    key.as_ptr().cast(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if rc >= 0 {
                return Err(setup(&format!("{label}: extended ACL is not supported")));
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ENODATA) {
                return Err(io_error(&format!("{label} ACL validation"), error));
            }
        }
        Ok(())
    }
    fn setup(detail: &str) -> Error {
        Error::new(ErrorKind::Io, format!("invalid shared OFD setup: {detail}"))
    }
    fn io_error(label: &str, e: io::Error) -> Error {
        let kind = if matches!(e.raw_os_error(), Some(libc::EACCES | libc::EPERM)) {
            ErrorKind::PermissionDenied
        } else {
            ErrorKind::Io
        };
        Error::new(kind, format!("{label}: {e}"))
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use shared_inode::{SharedInodeGuard, SharedInodePolicy};

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::shared_inode::range;
    use super::{ErrorKind, Result, SharedInodeGuard as Guard, SharedInodePolicy as Policy};
    use std::ffi::CString;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        root: std::path::PathBuf,
        lock: std::path::PathBuf,
        policy: Policy,
    }
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = loop {
                let path = std::env::temp_dir().join(format!(
                    "openxcvr-ofd-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => break path,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("exclusive fixture root: {e}"),
                }
            };
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            let lock = root.join("shared");
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock)
                .unwrap();
            fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
            let md = fs::metadata(&lock).unwrap();
            let parent = fs::metadata(&root).unwrap();
            let policy = Policy {
                directory_uid: unsafe { libc::geteuid() },
                directory_gid: unsafe { libc::getegid() },
                directory_mode: 0o700,
                directory_dev: parent.dev(),
                directory_ino: parent.ino(),
                file_uid: unsafe { libc::geteuid() },
                file_gid: unsafe { libc::getegid() },
                file_mode: 0o600,
                file_dev: md.dev(),
                file_ino: md.ino(),
            };
            Self { root, lock, policy }
        }
        fn acquire(&self, device: &File) -> Result<Guard> {
            Guard::acquire(device.as_fd(), &self.lock, &self.policy)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    fn device() -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/null")
            .unwrap()
    }
    fn kind<T>(result: Result<T>) -> ErrorKind {
        match result {
            Ok(_) => panic!("expected error"),
            Err(e) => e.kind,
        }
    }
    #[test]
    fn independent_opens_aliases_and_cleanup() {
        let _guard = crate::test_guard();
        let f = Fixture::new();
        let dev = device();
        let a = f.acquire(&dev).unwrap();
        assert_ne!(
            unsafe { libc::fcntl(a.file.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Busy);
        let alias_path = f.root.join("device-alias");
        symlink("/dev/null", &alias_path).unwrap();
        let alias = OpenOptions::new()
            .read(true)
            .write(true)
            .open(alias_path)
            .unwrap();
        assert_eq!(kind(f.acquire(&alias)), ErrorKind::Busy);
        let other = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/zero")
            .unwrap();
        let b = f.acquire(&other).unwrap();
        drop(b);
        drop(a);
        f.acquire(&dev).unwrap();
    }
    #[test]
    fn separate_process_contends() {
        let _guard = crate::test_guard();
        let f = Fixture::new();
        let dev = device();
        let a = f.acquire(&dev).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ofd_lock::tests::child_contender", "--nocapture"])
            .env("OPENXCVR_OFD_TEST_LOCK", &f.lock)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        drop(a);
        f.acquire(&dev).unwrap();
    }
    #[test]
    fn child_contender() {
        if let Some(lock) = std::env::var_os("OPENXCVR_OFD_TEST_LOCK") {
            let uid = unsafe { libc::geteuid() };
            let gid = unsafe { libc::getegid() };
            let md = fs::metadata(&lock).unwrap();
            let parent = fs::metadata(Path::new(&lock).parent().unwrap()).unwrap();
            let policy = Policy {
                directory_uid: uid,
                directory_gid: gid,
                directory_mode: 0o700,
                directory_dev: parent.dev(),
                directory_ino: parent.ino(),
                file_uid: uid,
                file_gid: gid,
                file_mode: 0o600,
                file_dev: md.dev(),
                file_ino: md.ino(),
            };
            assert_eq!(
                kind(Guard::acquire(device().as_fd(), Path::new(&lock), &policy)),
                ErrorKind::Busy
            );
        }
    }
    #[test]
    fn mapping_boundaries_and_alias_rdev() {
        let _guard = crate::test_guard();
        assert_eq!(range(0, 0).unwrap(), 0);
        assert_eq!(range(4095, 1_048_575).unwrap(), 4_294_967_295);
        assert_ne!(range(1, 0).unwrap(), range(0, 1).unwrap());
        assert_ne!(range(1, 0).unwrap(), range(2, 0).unwrap());
        assert_eq!(kind(range(4096, 0)), ErrorKind::Invalid);
        assert_eq!(kind(range(1, 1_048_576)), ErrorKind::Invalid);
        let f = Fixture::new();
        assert_eq!(
            kind(f.acquire(&File::open(&f.lock).unwrap())),
            ErrorKind::Invalid
        );
    }
    #[test]
    fn provision_and_replacement_refuse_without_fallback() {
        let _guard = crate::test_guard();
        let f = Fixture::new();
        let dev = device();
        let a = f.acquire(&dev).unwrap();
        fs::rename(&f.lock, f.root.join("old")).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&f.lock)
            .unwrap();
        fs::set_permissions(&f.lock, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io); // new inode, same mode
        fs::set_permissions(&f.lock, fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io);
        fs::remove_file(&f.lock).unwrap();
        symlink("old", &f.lock).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io);
        fs::remove_file(&f.lock).unwrap();
        fs::hard_link(f.root.join("old"), &f.lock).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io);
        drop(a);
    }
    #[test]
    fn parent_and_file_policy_fail_closed() {
        let _guard = crate::test_guard();
        let f = Fixture::new();
        let dev = device();
        fs::set_permissions(&f.root, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io);
        fs::set_permissions(&f.root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&f.lock, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::PermissionDenied);
        fs::set_permissions(&f.lock, fs::Permissions::from_mode(0o600)).unwrap();
        let mut policy = f.policy;
        policy.file_uid = policy.file_uid.wrapping_add(1);
        assert_eq!(
            kind(Guard::acquire(dev.as_fd(), &f.lock, &policy)),
            ErrorKind::Io
        );
        let mut wrong_inode = f.policy;
        wrong_inode.file_ino = wrong_inode.file_ino.wrapping_add(1);
        assert_eq!(
            kind(Guard::acquire(dev.as_fd(), &f.lock, &wrong_inode)),
            ErrorKind::Io
        );
        let link = f.root.join("alias");
        symlink(&f.root, &link).unwrap();
        assert_eq!(
            kind(Guard::acquire(dev.as_fd(), &link.join("shared"), &f.policy)),
            ErrorKind::Io
        );
    }
    #[test]
    fn parent_replacement_refuses() {
        let _guard = crate::test_guard();
        let f = Fixture::new();
        let dev = device();
        let moved = f.root.with_extension("moved");
        fs::rename(&f.root, &moved).unwrap();
        fs::create_dir(&f.root).unwrap();
        fs::set_permissions(&f.root, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Io);
        fs::remove_dir(&f.root).unwrap();
        fs::rename(moved, &f.root).unwrap();
        f.acquire(&dev).unwrap();
    }
    #[test]
    fn inherited_child_close_never_unlocks_parent() {
        let _guard = crate::test_guard();
        let f = Fixture::new();
        let dev = device();
        let guard = f.acquire(&dev).unwrap();
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            let refused = !guard.is_creator_process();
            drop(guard); // File::drop closes the inherited descriptor; no explicit unlock.
            unsafe { libc::_exit(if refused { 0 } else { 1 }) };
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert_eq!(status, 0);
        assert!(guard.is_creator_process());
        assert_eq!(kind(f.acquire(&dev)), ErrorKind::Busy);
        drop(guard);
        f.acquire(&dev).unwrap();
    }
    // The ignored parent is the only test permitted to provision administrator-owned
    // state. The separately named helper cannot recursively enter the parent.
    const CHILD_PREFIX: &str = "OPENXCVR_OFD_CHILD_";
    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    fn parameter(name: &str) -> u32 {
        std::env::var(name)
            .unwrap_or_else(|_| panic!("missing cross-UID fixture parameter {name}"))
            .parse()
            .unwrap_or_else(|_| panic!("invalid cross-UID fixture parameter {name}"))
    }
    fn measured(name: &str) -> u64 {
        std::env::var(name).unwrap().parse().unwrap()
    }
    fn reject_inherited_controls() {
        assert!(
            !std::env::vars_os().any(|(key, _)| key.to_string_lossy().starts_with(CHILD_PREFIX)),
            "inherited cross-UID helper control environment"
        );
    }
    fn child(policy: &Policy, lock: &Path, uid: u32, gid: u32, role: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--ignored",
                "--exact",
                "ofd_lock::tests::cross_uid_helper",
                "--nocapture",
            ])
            .env_clear()
            .env("OPENXCVR_OFD_CHILD_ROLE", role)
            .env("OPENXCVR_OFD_CHILD_UID", uid.to_string())
            .env("OPENXCVR_OFD_CHILD_GID", gid.to_string())
            .env("OPENXCVR_OFD_CHILD_LOCK", lock)
            .env(
                "OPENXCVR_OFD_CHILD_DIR_UID",
                policy.directory_uid.to_string(),
            )
            .env("OPENXCVR_OFD_CHILD_FILE_UID", policy.file_uid.to_string())
            .env(
                "OPENXCVR_OFD_CHILD_DIR_MODE",
                policy.directory_mode.to_string(),
            )
            .env("OPENXCVR_OFD_CHILD_FILE_MODE", policy.file_mode.to_string())
            .env(
                "OPENXCVR_OFD_CHILD_DIR_DEV",
                policy.directory_dev.to_string(),
            )
            .env(
                "OPENXCVR_OFD_CHILD_DIR_INO",
                policy.directory_ino.to_string(),
            )
            .env("OPENXCVR_OFD_CHILD_FILE_DEV", policy.file_dev.to_string())
            .env("OPENXCVR_OFD_CHILD_FILE_INO", policy.file_ino.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if unsafe { libc::geteuid() } == 0 {
            // Explicit order: discard inherited groups before dropping root.
            unsafe {
                command.pre_exec(move || {
                    if libc::setgroups(0, std::ptr::null()) != 0
                        || libc::setgid(gid) != 0
                        || libc::setuid(uid) != 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        command
    }
    fn nonblocking(fd: i32) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    // A child is owned from the instant spawn returns; errors and panics kill it
    // before the fixture's later Drop can remove its inode.
    struct OwnedChild(std::process::Child);
    impl OwnedChild {
        fn spawn(command: &mut Command) -> io::Result<Self> {
            let child = Self(command.spawn()?);
            nonblocking(child.0.stdout.as_ref().unwrap().as_raw_fd())?;
            nonblocking(child.0.stderr.as_ref().unwrap().as_raw_fd())?;
            Ok(child)
        }
        fn pid(&self) -> u32 {
            self.0.id()
        }
        fn ready(&mut self, deadline: std::time::Instant) -> io::Result<()> {
            let mut line = Vec::new();
            let fd = self.0.stderr.as_ref().unwrap().as_raw_fd();
            loop {
                let mut byte = [0];
                match unsafe { libc::read(fd, byte.as_mut_ptr().cast(), 1) } {
                    1 => {
                        line.push(byte[0]);
                        if byte[0] == b'\n' {
                            if line == b"OFD_HELD\n" {
                                return Ok(());
                            }
                            return Err(io::Error::other(format!(
                                "holder did not acquire: {}",
                                String::from_utf8_lossy(&line)
                            )));
                        }
                        if line.len() > 256 {
                            return Err(io::Error::other("holder readiness line too long"));
                        }
                    }
                    0 => return Err(io::Error::other("holder exited before readiness")),
                    -1 if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "holder never ready",
                            ));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    _ => return Err(io::Error::last_os_error()),
                }
            }
        }
        fn complete(&mut self, deadline: std::time::Instant, expected: &str) -> io::Result<()> {
            loop {
                if let Some(status) = self.0.try_wait()? {
                    let mut output = String::new();
                    // Pipes are nonblocking: never wait for an inherited writer.
                    match self.0.stdout.as_mut().unwrap().read_to_string(&mut output) {
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => return Err(e),
                    }
                    if status.success() && output.contains(expected) {
                        if output.contains("OFD_GROUPS") && unsafe { libc::geteuid() } == 0 {
                            print!("{output}");
                        }
                        return Ok(());
                    }
                    return Err(io::Error::other(format!(
                        "child {status} missing {expected}: {output}"
                    )));
                }
                if std::time::Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "child stalled"));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            // try_wait reaps an already exited child. On failure/unwind kill first.
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
                let deadline = std::time::Instant::now() + TIMEOUT;
                while std::time::Instant::now() < deadline {
                    if matches!(self.0.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                // The OS can hold an uninterruptible process. Never block teardown.
            }
        }
    }
    #[allow(clippy::too_many_arguments)] // Exact identities, roles, and observed PIDs are independent test inputs.
    fn exercise(
        policy: &Policy,
        lock: &Path,
        a: u32,
        b: u32,
        gid: u32,
        hold_role: &str,
        busy_role: &str,
        fail_after_ready: bool,
        pids: &mut Vec<u32>,
    ) -> io::Result<()> {
        let mut holder = OwnedChild::spawn(&mut child(policy, lock, a, gid, hold_role))?;
        pids.push(holder.pid());
        holder.ready(std::time::Instant::now() + TIMEOUT)?;
        if fail_after_ready {
            return Err(io::Error::other(
                "injected parent failure after holder starts",
            ));
        }
        let mut contender = OwnedChild::spawn(&mut child(policy, lock, b, gid, busy_role))?;
        pids.push(contender.pid());
        contender.complete(std::time::Instant::now() + TIMEOUT, "OFD_BUSY")?;
        drop(contender);
        drop(holder.0.stdin.take());
        holder.complete(std::time::Instant::now() + TIMEOUT, "1 passed")?;
        drop(holder);
        let mut released = OwnedChild::spawn(&mut child(policy, lock, b, gid, "released"))?;
        pids.push(released.pid());
        released.complete(std::time::Instant::now() + TIMEOUT, "OFD_ACQUIRED")
    }
    #[test]
    #[ignore = "internal helper; selected explicitly by cross-UID parent"]
    fn cross_uid_helper() {
        let role = std::env::var("OPENXCVR_OFD_CHILD_ROLE").expect("helper role required");
        if role == "never_ready" {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        if role == "stall" {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        let lock = std::path::PathBuf::from(std::env::var_os("OPENXCVR_OFD_CHILD_LOCK").unwrap());
        let uid = parameter("OPENXCVR_OFD_CHILD_UID");
        let gid = parameter("OPENXCVR_OFD_CHILD_GID");
        let policy = Policy {
            directory_uid: parameter("OPENXCVR_OFD_CHILD_DIR_UID"),
            directory_gid: gid,
            directory_mode: parameter("OPENXCVR_OFD_CHILD_DIR_MODE"),
            directory_dev: measured("OPENXCVR_OFD_CHILD_DIR_DEV"),
            directory_ino: measured("OPENXCVR_OFD_CHILD_DIR_INO"),
            file_uid: parameter("OPENXCVR_OFD_CHILD_FILE_UID"),
            file_gid: gid,
            file_mode: parameter("OPENXCVR_OFD_CHILD_FILE_MODE"),
            file_dev: measured("OPENXCVR_OFD_CHILD_FILE_DEV"),
            file_ino: measured("OPENXCVR_OFD_CHILD_FILE_INO"),
        };
        assert_eq!(unsafe { libc::geteuid() }, uid);
        assert_eq!(unsafe { libc::getegid() }, gid);
        let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        assert!(count >= 0, "getgroups failed");
        let mut groups = vec![0; count as usize];
        assert_eq!(
            unsafe { libc::getgroups(count, groups.as_mut_ptr()) },
            count
        );
        println!("OFD_GROUPS primary_gid={gid} supplementary={groups:?}");
        let dev = device();
        match role.as_str() {
            "hold" => {
                let guard = Guard::acquire(dev.as_fd(), &lock, &policy).unwrap();
                eprintln!("OFD_HELD");
                std::io::stderr().flush().unwrap();
                let mut input = Vec::new();
                std::io::stdin().read_to_end(&mut input).unwrap();
                assert!(input.is_empty(), "unexpected release signal");
                drop(guard);
            }
            "busy" => {
                assert_eq!(
                    kind(Guard::acquire(dev.as_fd(), &lock, &policy)),
                    ErrorKind::Busy
                );
                println!("OFD_BUSY");
            }
            "released" => {
                let _guard = Guard::acquire(dev.as_fd(), &lock, &policy).unwrap();
                println!("OFD_ACQUIRED");
            }
            _ => panic!("unknown cross-UID child role"),
        }
    }
    #[test]
    fn cross_uid_parent_rejects_inherited_helper_environment() {
        let _guard = crate::test_guard();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--ignored",
                "--exact",
                "ofd_lock::tests::cross_uid_provisioned_fixture_required",
                "--nocapture",
            ])
            .env("OPENXCVR_OFD_CHILD_ROLE", "hold");
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = OwnedChild::spawn(&mut command).unwrap();
        let result = child.complete(std::time::Instant::now() + TIMEOUT, "1 passed");
        assert_eq!(
            result
                .expect_err("parent accepted inherited control")
                .kind(),
            io::ErrorKind::Other
        );
        let mut stderr = String::new();
        let _ = child.0.stderr.as_mut().unwrap().read_to_string(&mut stderr);
        assert!(
            stderr.contains("inherited cross-UID helper control environment"),
            "{stderr}"
        );
    }
    #[test]
    fn cross_uid_child_failures_reap_and_clean_owned_fixture() {
        let _guard = crate::test_guard();
        for (hold, busy, fail) in [
            ("never_ready", "busy", false),
            ("hold", "stall", false),
            ("hold", "busy", true),
        ] {
            let mut pids = Vec::new();
            let path;
            let start = std::time::Instant::now();
            {
                let fixture = Fixture::new();
                path = fixture.root.clone();
                let result = exercise(
                    &fixture.policy,
                    &fixture.lock,
                    fixture.policy.file_uid,
                    fixture.policy.file_uid,
                    fixture.policy.file_gid,
                    hold,
                    busy,
                    fail,
                    &mut pids,
                );
                let error = result.expect_err("fault scenario unexpectedly succeeded");
                assert_eq!(
                    error.kind(),
                    if fail {
                        io::ErrorKind::Other
                    } else {
                        io::ErrorKind::TimedOut
                    },
                    "wrong failure for {hold}/{busy}: {error}"
                );
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(12),
                "failure unbounded"
            );
            assert!(!path.exists(), "owned fixture not cleaned");
            for pid in pids {
                assert_eq!(
                    unsafe { libc::kill(pid as i32, 0) },
                    -1,
                    "child {pid} not reaped"
                );
                assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
            }
        }
    }
    #[test]
    fn cross_uid_parent_unwind_reaps_holder_before_fixture_cleanup() {
        let _guard = crate::test_guard();
        let fixture = Fixture::new();
        let path = fixture.root.clone();
        let mut pid = None;
        let start = std::time::Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut holder = OwnedChild::spawn(&mut child(
                &fixture.policy,
                &fixture.lock,
                fixture.policy.file_uid,
                fixture.policy.file_gid,
                "hold",
            ))
            .unwrap();
            pid = Some(holder.pid());
            holder.ready(std::time::Instant::now() + TIMEOUT).unwrap();
            panic!("injected parent assertion after holder starts");
        }));
        assert!(result.is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(12));
        let pid = pid.unwrap();
        assert_eq!(
            unsafe { libc::kill(pid as i32, 0) },
            -1,
            "child not reaped on unwind"
        );
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        drop(fixture);
        assert!(!path.exists(), "owned fixture not cleaned after unwind");
    }
    #[test]
    fn cross_uid_harness_same_uid_smoke() {
        let _guard = crate::test_guard();
        let fixture = Fixture::new();
        exercise(
            &fixture.policy,
            &fixture.lock,
            fixture.policy.file_uid,
            fixture.policy.file_uid,
            fixture.policy.file_gid,
            "hold",
            "busy",
            false,
            &mut Vec::new(),
        )
        .unwrap();
    }
    #[test]
    #[ignore = "requires root and OPENXCVR_OFD_UID_A, OPENXCVR_OFD_UID_B, OPENXCVR_OFD_GID"]
    fn cross_uid_provisioned_fixture_required() {
        let _guard = crate::test_guard();
        reject_inherited_controls(); // Before privilege or fixture prerequisites.
        assert_eq!(
            unsafe { libc::geteuid() },
            0,
            "cross-UID fixture requires administrator identity"
        );
        let a = parameter("OPENXCVR_OFD_UID_A");
        let b = parameter("OPENXCVR_OFD_UID_B");
        let gid = parameter("OPENXCVR_OFD_GID");
        assert!(
            a != 0 && b != 0 && a != b && gid != 0,
            "two distinct nonroot UIDs and a nonroot shared GID required"
        );
        assert!(
            unsafe { !libc::getpwuid(a).is_null() && !libc::getpwuid(b).is_null() },
            "cross-UID fixture requires two existing accounts"
        );
        assert!(
            unsafe { !libc::getgrgid(gid).is_null() },
            "cross-UID fixture requires an existing shared group"
        );
        let tmp = fs::symlink_metadata("/tmp").unwrap();
        assert!(
            tmp.file_type().is_dir() && tmp.uid() == 0 && tmp.mode() & 0o7777 == 0o1777,
            "fixture requires a root-owned sticky /tmp"
        );
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = loop {
            let path = Path::new("/tmp").join(format!(
                "openxcvr-cross-uid-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("exclusive cross-UID fixture root: {e}"),
            }
        };
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join("shared"));
                let _ = fs::remove_dir(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let lock = root.join("shared");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&lock)
            .unwrap();
        let croot = CString::new(root.as_os_str().as_bytes()).unwrap();
        let clock = CString::new(lock.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::chown(croot.as_ptr(), 0, gid) },
            0,
            "fixture directory chown failed"
        );
        assert_eq!(
            unsafe { libc::chown(clock.as_ptr(), 0, gid) },
            0,
            "fixture file chown failed"
        );
        fs::set_permissions(&root, fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o660)).unwrap();
        let dir_md = fs::metadata(&root).unwrap();
        let file_md = fs::metadata(&lock).unwrap();
        let policy = Policy {
            directory_uid: 0,
            directory_gid: gid,
            directory_mode: 0o750,
            directory_dev: dir_md.dev(),
            directory_ino: dir_md.ino(),
            file_uid: 0,
            file_gid: gid,
            file_mode: 0o660,
            file_dev: file_md.dev(),
            file_ino: file_md.ino(),
        };
        let mut pids = Vec::new();
        exercise(&policy, &lock, a, b, gid, "hold", "busy", false, &mut pids).unwrap();
        println!("cross-UID fixture: UIDs {a} -> {b}, shared GID {gid}, supplementary groups reported by each child; inode {}:{}, independent child opens; Busy then acquired after release", file_md.dev(), file_md.ino());
    }
}

#[cfg(test)]
mod public_api_tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "openxcvr-ofd-api-{tag}-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
                        }
                        return Self(path);
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("create temp dir: {e}"),
                }
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ofd_lock_contends_and_releases_on_drop_without_unlinking() {
        let _guard = crate::test_guard();
        let dir = TempDir::new("basic");
        let first = OfdLock::acquire_in_dir(&dir.0, "dev-0.lock").expect("first acquire");
        assert!(first.is_creator_process());
        let err = OfdLock::acquire_in_dir(&dir.0, "dev-0.lock").expect_err("must contend");
        assert_eq!(err.kind, ErrorKind::Busy);
        let lock_path = dir.0.join("dev-0.lock");
        assert!(lock_path.exists());
        drop(first);
        // POSIX inode lock discipline: file remains on disk after drop.
        assert!(lock_path.exists());
        let second = OfdLock::acquire_in_dir(&dir.0, "dev-0.lock").expect("re-acquire after drop");
        drop(second);
    }

    #[test]
    fn ofd_lock_rejects_invalid_names_and_prefixes() {
        let dir = TempDir::new("names");
        for bad in ["", ".", "..", "a/b", "a\\b", "bad\0name"] {
            assert_eq!(
                OfdLock::acquire_in_dir(&dir.0, bad).unwrap_err().kind,
                ErrorKind::Invalid,
                "name {bad:?}"
            );
        }
        for bad_prefix in ["", "a/b", "a.b", "bad space"] {
            assert_eq!(
                OfdLock::acquire_key_in_dir(&dir.0, bad_prefix, OsStr::new("/dev/hidraw0"))
                    .unwrap_err()
                    .kind,
                ErrorKind::Invalid,
                "prefix {bad_prefix:?}"
            );
        }
    }

    #[test]
    fn ofd_lock_acquire_key_in_dir_canonicalizes_aliases() {
        let _guard = crate::test_guard();
        let dir = TempDir::new("key-alias");
        let target = dir.0.join("target-node");
        fs::write(&target, []).unwrap();
        let lock_dir = dir.0.join("locks");
        let first =
            OfdLock::acquire_key_in_dir(&lock_dir, "openxcvr-hid", target.as_os_str()).unwrap();
        #[cfg(unix)]
        {
            let alias = dir.0.join("alias-node");
            std::os::unix::fs::symlink(&target, &alias).unwrap();
            let err = OfdLock::acquire_key_in_dir(&lock_dir, "openxcvr-hid", alias.as_os_str())
                .unwrap_err();
            assert_eq!(err.kind, ErrorKind::Busy);
        }
        drop(first);
        OfdLock::acquire_key_in_dir(&lock_dir, "openxcvr-hid", target.as_os_str()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unix_rejects_symlink_and_group_or_world_writable_dirs_and_leaf() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let _guard = crate::test_guard();
        let root = TempDir::new("perms");

        // 1. Group-writable lock directory rejected.
        let group_dir = root.0.join("group-writable");
        fs::create_dir(&group_dir).unwrap();
        fs::set_permissions(&group_dir, fs::Permissions::from_mode(0o770)).unwrap();
        assert_eq!(
            ensure_private_dir(&group_dir).unwrap_err().kind,
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            OfdLock::acquire_in_dir(&group_dir, "a.lock")
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        // 2. World-readable/writable lock directory rejected.
        let world_dir = root.0.join("world-open");
        fs::create_dir(&world_dir).unwrap();
        fs::set_permissions(&world_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            OfdLock::acquire_in_dir(&world_dir, "a.lock")
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        // 3. Symlinked lock directory rejected.
        let real_dir = root.0.join("real");
        fs::create_dir(&real_dir).unwrap();
        fs::set_permissions(&real_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let sym_dir = root.0.join("sym-dir");
        symlink(&real_dir, &sym_dir).unwrap();
        assert_eq!(
            ensure_private_dir(&sym_dir).unwrap_err().kind,
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            OfdLock::acquire_in_dir(&sym_dir, "a.lock")
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        // 4. Symlinked leaf lockfile rejected.
        let decoy = root.0.join("decoy");
        fs::write(&decoy, []).unwrap();
        let sym_leaf = real_dir.join("sym.lock");
        symlink(&decoy, &sym_leaf).unwrap();
        assert_eq!(
            OfdLock::acquire_in_dir(&real_dir, "sym.lock")
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        // 5. Pre-existing world-writable lockfile rejected.
        let wide_leaf = real_dir.join("wide.lock");
        fs::write(&wide_leaf, []).unwrap();
        fs::set_permissions(&wide_leaf, fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(
            OfdLock::acquire_in_dir(&real_dir, "wide.lock")
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        // 6. Hardlinked leaf lockfile (nlink > 1) rejected.
        let linked_a = root.0.join("external-target");
        fs::write(&linked_a, []).unwrap();
        fs::set_permissions(&linked_a, fs::Permissions::from_mode(0o600)).unwrap();
        let linked_b = real_dir.join("hardlink.lock");
        fs::hard_link(&linked_a, &linked_b).unwrap();
        assert_eq!(
            OfdLock::acquire_in_dir(&real_dir, "hardlink.lock")
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        // 7. Legacy 0644 single-linked file owned by current UID inside verified
        //    0700 directory is accepted and tightened in place to 0600.
        let legacy_leaf = real_dir.join("legacy.lock");
        fs::write(&legacy_leaf, []).unwrap();
        fs::set_permissions(&legacy_leaf, fs::Permissions::from_mode(0o644)).unwrap();
        let _legacy_guard = OfdLock::acquire_in_dir(&real_dir, "legacy.lock")
            .expect("legacy single-linked file inside 0700 dir accepted");
        assert_eq!(fs::metadata(&legacy_leaf).unwrap().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn xdg_runtime_dir_validates_strictly_and_falls_back_when_unset() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::process::Command;

        let _guard = crate::test_guard();
        let root = TempDir::new("xdg");
        let good_xdg = root.0.join("good-xdg");
        fs::create_dir(&good_xdg).unwrap();
        fs::set_permissions(&good_xdg, fs::Permissions::from_mode(0o700)).unwrap();

        let bad_mode = root.0.join("bad-mode");
        fs::create_dir(&bad_mode).unwrap();
        fs::set_permissions(&bad_mode, fs::Permissions::from_mode(0o770)).unwrap();

        let sym_xdg = root.0.join("sym-xdg");
        symlink(&good_xdg, &sym_xdg).unwrap();

        let run = |xdg: Option<&Path>, mode: &str| {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--ignored",
                "--exact",
                "ofd_lock::public_api_tests::xdg_env_helper",
                "--nocapture",
            ])
            .env("OPENXCVR_XDG_TEST_MODE", mode);
            match xdg {
                Some(path) => {
                    cmd.env("XDG_RUNTIME_DIR", path);
                }
                None => {
                    cmd.env_remove("XDG_RUNTIME_DIR");
                }
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "mode={mode} stderr={}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run(Some(&good_xdg), "ok");
        run(Some(&bad_mode), "deny");
        run(Some(&sym_xdg), "deny");
        run(Some(Path::new("relative/path")), "deny");
        run(None, "fallback");
    }

    #[cfg(unix)]
    #[ignore = "spawned only by xdg_runtime_dir_validates_strictly_and_falls_back_when_unset"]
    #[test]
    fn xdg_env_helper() {
        let Some(mode) = std::env::var("OPENXCVR_XDG_TEST_MODE").ok() else {
            return;
        };
        match mode.as_str() {
            "ok" => {
                let dir = private_lock_dir().expect("valid XDG_RUNTIME_DIR");
                let expected = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
                    .join("openxcvr")
                    .join("locks");
                assert_eq!(dir, expected);
                let _lock = OfdLock::acquire_key(OsStr::new("/dev/hidraw-xdg-test")).unwrap();
            }
            "deny" => {
                assert_eq!(
                    private_lock_dir().unwrap_err().kind,
                    ErrorKind::PermissionDenied
                );
            }
            "fallback" => {
                let dir = private_lock_dir().expect("fallback to /tmp per-uid dir");
                let uid = unsafe { libc::geteuid() };
                assert_eq!(dir, PathBuf::from(format!("/tmp/openxcvr-locks-{uid}")));
            }
            other => panic!("unexpected mode: {other}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn fd_bound_ofd_lock_contends_across_open_file_descriptions_and_respects_dup() {
        use std::fs::OpenOptions;

        let _guard = crate::test_guard();
        let dir = TempDir::new("fd-bound");
        let path = dir.0.join("device-node");
        fs::write(&path, []).unwrap();

        let fd1 = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let fd2 = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();

        // 1. Guard on fd1 blocks separate OFD fd2, and releases on drop.
        let lock1 = FdLockGuard::acquire(fd1.as_fd()).expect("lock fd1");
        assert!(lock1.is_creator_process());
        assert_eq!(
            FdLockGuard::acquire(fd2.as_fd()).unwrap_err().kind,
            ErrorKind::Busy
        );
        drop(lock1);
        let lock2 = FdLockGuard::acquire(fd2.as_fd()).expect("lock fd2 after drop");
        drop(lock2);

        // 2. OwnedFdLock with dup() preserves lock until last descriptor of that OFD closes.
        let owned = OwnedFd::from(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap(),
        );
        let owned_lock = OwnedFdLock::acquire(owned).expect("acquire OwnedFdLock");
        let dup_fd = owned_lock.as_fd().try_clone_to_owned().expect("dup fd");
        assert_eq!(try_lock_fd(fd2.as_fd()).unwrap_err().kind, ErrorKind::Busy);
        // Dropping owned_lock closes its fd, but dup_fd still references the same OFD.
        drop(owned_lock);
        assert_eq!(try_lock_fd(fd2.as_fd()).unwrap_err().kind, ErrorKind::Busy);
        // Closing the final dup releases the OFD lock.
        drop(dup_fd);
        try_lock_fd(fd2.as_fd()).expect("lock acquired after last OFD descriptor closed");
        unlock_fd(fd2.as_fd()).expect("explicit unlock");

        // 3. OwnedFdLock::into_inner unlocks and returns the fd.
        let owned2 = OwnedFd::from(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap(),
        );
        let owned_lock2 = OwnedFdLock::acquire(owned2).expect("acquire second OwnedFdLock");
        assert_eq!(try_lock_fd(fd2.as_fd()).unwrap_err().kind, ErrorKind::Busy);
        let returned_fd = owned_lock2.into_inner();
        try_lock_fd(fd2.as_fd()).expect("unlocked by into_inner");
        unlock_fd(fd2.as_fd()).unwrap();
        drop(returned_fd);

        // 4. Plain drop(owned_lock) without into_inner closes fd and releases the lock.
        let owned3 = OwnedFd::from(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap(),
        );
        let owned_lock3 = OwnedFdLock::acquire(owned3).expect("acquire third OwnedFdLock");
        assert_eq!(try_lock_fd(fd2.as_fd()).unwrap_err().kind, ErrorKind::Busy);
        drop(owned_lock3);
        try_lock_fd(fd2.as_fd()).expect("plain drop(OwnedFdLock) releases lock");
        unlock_fd(fd2.as_fd()).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fd_lock_guard_drop_in_forked_child_never_unlocks_parent() {
        use std::fs::OpenOptions;

        let _guard = crate::test_guard();
        let dir = TempDir::new("fd-fork");
        let path = dir.0.join("device-node");
        fs::write(&path, []).unwrap();

        let fd1 = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let fd2 = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let guard = FdLockGuard::acquire(fd1.as_fd()).expect("parent lock");

        // SAFETY: child only runs async-signal-safe checks and _exit.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            let not_creator = !guard.is_creator_process();
            drop(guard); // Must NOT call unlock_fd in forked child.
            unsafe { libc::_exit(if not_creator { 0 } else { 1 }) };
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert_eq!(status, 0);

        // Parent's OFD lock MUST still be held!
        assert_eq!(try_lock_fd(fd2.as_fd()).unwrap_err().kind, ErrorKind::Busy);
        drop(guard);
        try_lock_fd(fd2.as_fd()).expect("parent drop releases lock");
        unlock_fd(fd2.as_fd()).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn probe_key_in_dir_is_read_only_and_detects_active_ofd_lock() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let _guard = crate::test_guard();
        let root = TempDir::new("probe-ro");
        let missing_dir = root.0.join("does-not-exist");
        let key = OsStr::new("/dev/openxcvr-probe-ro-test");

        // 1. Missing lock directory reports unlocked and is NOT created.
        assert!(!probe_key_in_dir(&missing_dir, "openxcvr", key).unwrap());
        assert!(
            !missing_dir.exists(),
            "read-only probe must not create missing lock directory"
        );

        // 2. Existing empty 0700 directory reports unlocked and no lock file is created.
        let lock_dir = root.0.join("locks");
        fs::create_dir(&lock_dir).unwrap();
        fs::set_permissions(&lock_dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!probe_key_in_dir(&lock_dir, "openxcvr", key).unwrap());
        assert_eq!(
            fs::read_dir(&lock_dir).unwrap().count(),
            0,
            "read-only probe must not create any lock file"
        );

        // 3. When an OfdLock is held, read-only F_OFD_GETLK reports locked (true);
        //    after drop, it reports unlocked (false) without acquiring or mutating.
        let held = OfdLock::acquire_key_in_dir(&lock_dir, "openxcvr", key).unwrap();
        assert!(probe_key_in_dir(&lock_dir, "openxcvr", key).unwrap());
        drop(held);
        assert!(!probe_key_in_dir(&lock_dir, "openxcvr", key).unwrap());

        // 4. Symlinked directory and symlinked/world-writable leaf fail closed without mutating.
        let sym_dir = root.0.join("sym-dir");
        symlink(&lock_dir, &sym_dir).unwrap();
        assert_eq!(
            probe_key_in_dir(&sym_dir, "openxcvr", key)
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );

        let decoy = root.0.join("decoy");
        fs::write(&decoy, []).unwrap();
        let sym_key = OsStr::new("/dev/openxcvr-probe-sym");
        let sym_name = key_lock_filename("openxcvr", sym_key).unwrap();
        symlink(&decoy, lock_dir.join(&sym_name)).unwrap();
        assert_eq!(
            probe_key_in_dir(&lock_dir, "openxcvr", sym_key)
                .unwrap_err()
                .kind,
            ErrorKind::PermissionDenied
        );
    }
}
