//! Exclusive advisory locking for a UI verification scratch lock file.
//!
//! The lock file is opened through the scratch directory's capability, but
//! `cap_std` exposes no file-locking operation, while the standard library's
//! lock API only accepts a `std::fs::File`. This module is the single ambient
//! boundary that adapts the capability-opened file to the OS lock. It is
//! excluded from `no_std_fs_operations` in `dylint.toml` for both UI-suite
//! crates and must not gain any other filesystem operation.

use std::{
    fs::TryLockError,
    io, thread,
    time::{Duration, Instant},
};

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
        Self::wait_for_lock(&file, Duration::from_secs(1200))?;
        Ok(Self { _file: file })
    }

    /// Bound contention separately from the outer runner's whole-suite deadline.
    fn wait_for_lock(file: &std::fs::File, timeout: Duration) -> io::Result<()> {
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(()),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) if start.elapsed() >= timeout => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "UI scratch lock is busy",
                    ));
                }
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

#[test]
fn collision_times_out_and_release_allows_reuse() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let dir = cap_std::fs::Dir::open_ambient_dir(workspace.path(), cap_std::ambient_authority())?;
    let first = dir.create("lock")?.into_std();
    let second = dir
        .open_with("lock", cap_std::fs::OpenOptions::new().write(true))?
        .into_std();
    ExclusiveLock::wait_for_lock(&first, Duration::ZERO)?;
    let error = ExclusiveLock::wait_for_lock(&second, Duration::ZERO)
        .expect_err("a second open must report contention");
    if error.kind() != io::ErrorKind::TimedOut {
        return Err(error);
    }
    drop(first);
    ExclusiveLock::wait_for_lock(&second, Duration::ZERO)
}
