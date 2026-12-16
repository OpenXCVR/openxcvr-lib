//! Advisory cross-process exclusivity for device opens.
//!
//! One lock per key (a HID device path, an i2c adapter node). Held for the
//! lifetime of the device handle, so a second cooperating open in the same
//! lock namespace reports [`ErrorKind::Busy`], never [`ErrorKind::Io`].
//!
//! The lock binds cooperating processes only: a foreign program that ignores
//! the lock file can still open the device (Windows shares hidraw-style device
//! opens, and i2c-dev has no kernel ownership). The receipt states busy
//! behaviour for cooperating processes, never universal exclusive ownership.
//!
//! Backed by [`crate::ofd_lock::OfdLock`]: on Linux this uses an Open File
//! Description lock (`F_OFD_SETLK`) inside a verified `0700` per-UID directory;
//! on other Unix systems it uses `flock(LOCK_EX | LOCK_NB)`; on Windows it uses
//! `LockFileEx`. Lock lifetime follows the open file description: the lock
//! persists while any descriptor, including one duplicated or inherited by a
//! forked child, refers to that description. Dropping a [`DeviceLock`] closes
//! that handle's descriptor without unlinking the lock file; existing
//! close-on-exec ends pre-exec copies on successful `execve`.

use std::ffi::OsStr;

use crate::ofd_lock::{per_uid_temp_lock_dir, OfdLock};
use crate::Result;

/// An advisory per-key lock.
///
/// On Unix the lock namespace is per effective UID under `/tmp`, independent
/// of `XDG_RUNTIME_DIR` so cooperating processes across sessions contend on
/// the same inode. Processes with different effective UIDs or isolated `/tmp`
/// namespaces (such as separate `PrivateTmp` environments) do not contend for
/// this path lock (see [`crate::ofd_lock::try_lock_fd`] for FD-bound locking
/// directly on an open device descriptor).
///
/// On Unix, the lock's lifetime follows the underlying open file description:
/// the lock persists as long as any open descriptor refers to that description,
/// including copies duplicated across `fork` or handle duplication. Dropping the
/// handle closes that handle's descriptor without unlinking the lock file; if
/// an inherited or duplicated copy remains open (such as in a concurrently
/// spawned child prior to `execve`), the lock remains held until that copy is
/// closed or closed on exec.
#[derive(Debug)]
pub struct DeviceLock {
    lock: OfdLock,
}

impl DeviceLock {
    /// Takes the advisory lock for `key`. Reports [`crate::ErrorKind::Busy`]
    /// when another cooperating process in the same lock namespace already
    /// holds it.
    pub fn acquire(key: &OsStr) -> Result<Self> {
        let dir = per_uid_temp_lock_dir()?;
        let lock = OfdLock::acquire_key_in_dir(&dir, "openxcvr", key)?;
        Ok(Self { lock })
    }

    /// Returns `true` when called in the process that acquired this lock.
    #[must_use]
    pub fn is_creator_process(&self) -> bool {
        self.lock.is_creator_process()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn second_acquire_of_a_held_key_reports_busy() {
        let _guard = crate::test_guard();
        let key = OsStr::new("/dev/i2c-test-held");
        let held = DeviceLock::acquire(key).expect("first acquire");
        assert!(held.is_creator_process());
        let error = DeviceLock::acquire(key).expect_err("second acquire must fail");
        assert_eq!(error.kind, ErrorKind::Busy);
        drop(held);
        DeviceLock::acquire(key).expect("released on drop");
    }

    #[test]
    fn different_keys_do_not_collide() {
        let a = DeviceLock::acquire(OsStr::new("/dev/i2c-test-a")).expect("lock a");
        let b = DeviceLock::acquire(OsStr::new("/dev/i2c-test-b")).expect("lock b");
        drop((a, b));
    }

    #[cfg(unix)]
    #[test]
    fn held_node_is_busy_across_runtime_dirs_and_path_aliases() {
        let _guard = crate::test_guard();
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("openxcvr-lock-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let node = dir.join("node");
        let alias = dir.join("alias");
        std::fs::write(&node, []).unwrap();
        symlink(&node, &alias).unwrap();
        let held = DeviceLock::acquire(node.as_os_str()).unwrap();
        for path in [&node, &alias] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("exclusive::tests::child_checks_lock")
                .arg("--ignored")
                .arg("--nocapture")
                .env("XDG_RUNTIME_DIR", dir.join("other-runtime"))
                .env("OPENXCVR_LOCK_TEST_ALIAS", path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(
                result.success(),
                "second process bypassed advisory lock for {path:?}"
            );
        }
        drop(held);
        DeviceLock::acquire(alias.as_os_str()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn duplicate_handle_preserves_lock_until_last_close() {
        let _guard = crate::test_guard();
        let key = OsStr::new("/dev/i2c-test-dup");
        let held = DeviceLock::acquire(key).expect("first acquire");
        let duplicate = held.lock.try_clone_file().expect("try_clone file");
        drop(held);
        let error =
            DeviceLock::acquire(key).expect_err("lock must persist while duplicate is open");
        assert_eq!(error.kind, ErrorKind::Busy);
        drop(duplicate);
        DeviceLock::acquire(key).expect("released once all file copies close");
    }

    #[cfg(unix)]
    #[ignore = "spawned only by held_node_is_busy_across_runtime_dirs_and_path_aliases"]
    #[test]
    fn child_checks_lock() {
        if let Some(alias) = std::env::var_os("OPENXCVR_LOCK_TEST_ALIAS") {
            assert_eq!(
                DeviceLock::acquire(&alias).unwrap_err().kind,
                ErrorKind::Busy
            );
        }
    }
}
