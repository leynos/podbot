//! Exclusive advisory locking for a UI verification scratch lock file.
//!
//! The lock file is opened through the scratch directory's capability, but
//! `cap_std` exposes no file-locking operation, while the standard library's
//! lock API only accepts a `std::fs::File`. This module is the single ambient
//! boundary that adapts the capability-opened file to the OS lock. It is
//! excluded from `no_std_fs_operations` in `dylint.toml` for both UI-suite
//! crates and must not gain any other filesystem operation.

use std::{fs::TryLockError, io};

use cap_std::fs_utf8::{Dir, OpenOptions};

/// Guard retaining the exclusive OS lock until it is dropped.
#[must_use = "dropping the guard releases the exclusive scratch lock"]
pub(super) struct ExclusiveLock {
    _file: std::fs::File,
}

impl ExclusiveLock {
    /// Open and exclusively lock `name` inside the capability-scoped `dir`.
    ///
    /// The file is opened without truncation and kept open for the guard's
    /// lifetime, so the operating system releases the lock on normal drop or
    /// unexpected process exit.
    ///
    /// # Errors
    ///
    /// Returns the open or lock failure reported by the operating system.
    pub(super) fn acquire(dir: &Dir, name: &str) -> std::io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        let file = dir.open_with(name, &options)?.into_std();
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::Error(error)) => Err(error),
            Err(TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}
