//! Per-test trybuild scratch directories and their cross-process lock.
//!
//! Each UI verification child receives a `CARGO_TARGET_DIR` keyed by its
//! qualified test name. trybuild derives both its generated package directory
//! and its nested Cargo target directory from Cargo metadata, so distinct tests
//! no longer write one generated `Cargo.toml` in `target/tests/trybuild/podbot`.
//! Repeated invocations of the same test take an exclusive lock on that
//! directory, so warm build output is reused without concurrent writers.

use camino::{Utf8Path, Utf8PathBuf};
use cap_std::{ambient_authority, fs_utf8::Dir};
use std::{
    io,
    process::Command,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use super::{CompatibilityExecutables, VerificationError};

/// Exclusive advisory locking over a capability-opened lock file.
mod lock_file;

/// Directory under the Cargo target directory that owns UI verification trees.
const SCRATCH_ROOT: &str = "ui-verification";

/// Lock file kept beside each test's trybuild project directory.
const LOCK_FILE: &str = "ui-verification.lock";

/// Cache Cargo's absolute target root before overriding it for any UI child.
pub(super) fn base_target_directory(
    tools: &CompatibilityExecutables,
) -> Result<&'static Utf8Path, VerificationError> {
    static ROOT: OnceLock<Result<Utf8PathBuf, String>> = OnceLock::new();
    ROOT.get_or_init(|| metadata_root(tools))
        .as_deref()
        .map_err(|detail| VerificationError::TargetMetadata(detail.clone()))
}

/// Ask the selected Cargo to apply its own configuration and environment precedence.
fn metadata_root(tools: &CompatibilityExecutables) -> Result<Utf8PathBuf, String> {
    let output = Command::new(tools.cargo.as_str())
        .args(["metadata", "--no-deps", "--format-version=1"])
        .env("RUSTC", tools.rustc.as_str())
        .env("RUSTUP_TOOLCHAIN", &tools.toolchain)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    parse_target_directory(&output.stdout)
}

/// Reject malformed metadata instead of silently using a shared fallback tree.
pub(super) fn parse_target_directory(bytes: &[u8]) -> Result<Utf8PathBuf, String> {
    #[derive(serde::Deserialize)]
    struct Metadata {
        target_directory: String,
    }
    let metadata: Metadata = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let root = Utf8PathBuf::from(metadata.target_directory);
    if root.is_absolute() {
        Ok(root)
    } else {
        Err(format!("expected absolute target directory, got {root:?}"))
    }
}

/// Exclusive use of one test's reusable trybuild scratch directory.
///
/// The directory path is deterministic, so warm-up and full runs of the same
/// test share its build tree. The lock is held until the guard is dropped and
/// is released by the operating system if the holder exits unexpectedly.
#[must_use = "the scratch directory stays locked until the guard is dropped"]
pub(crate) struct ScratchDirectory {
    target_dir: Utf8PathBuf,
    _lock: lock_file::ExclusiveLock,
}

impl ScratchDirectory {
    /// Create and exclusively lock the scratch directory for `qualified_test`.
    ///
    /// # Errors
    ///
    /// Returns [`VerificationError::InvalidTestName`] when the qualified name
    /// cannot name a portable directory, or
    /// [`VerificationError::ScratchDirectory`] when the directory, lock file or
    /// lock cannot be prepared.
    pub(super) fn acquire(
        base_target_dir: &Utf8Path,
        qualified_test: &str,
    ) -> Result<Self, VerificationError> {
        wait_for_scratch(
            || Self::try_acquire(base_target_dir, qualified_test),
            LOCK_BUDGET,
        )
    }

    /// Take one lock without sleeping while another guard may be held.
    pub(super) fn try_acquire(
        base_target_dir: &Utf8Path,
        qualified_test: &str,
    ) -> Result<Self, VerificationError> {
        let target_dir = scratch_target_dir(base_target_dir, qualified_test)?;
        Dir::create_ambient_dir_all(&target_dir, ambient_authority())
            .map_err(|source| scratch_error(&target_dir, source))?;
        let dir = Dir::open_ambient_dir(&target_dir, ambient_authority())
            .map_err(|source| scratch_error(&target_dir, source))?;
        let lock = lock_file::ExclusiveLock::acquire(&dir, LOCK_FILE)
            .map_err(|source| scratch_error(&target_dir.join(LOCK_FILE), source))?;
        Ok(Self {
            target_dir,
            _lock: lock,
        })
    }

    /// The `CARGO_TARGET_DIR` value that isolates this test's trybuild tree.
    #[must_use]
    pub(super) fn target_dir(&self) -> &Utf8Path {
        &self.target_dir
    }
}

/// Wrap a filesystem failure with the scratch path that could not be prepared.
fn scratch_error(path: &Utf8Path, source: std::io::Error) -> VerificationError {
    VerificationError::ScratchDirectory {
        path: path.to_owned(),
        source,
    }
}

/// Derive a deterministic scratch directory from the qualified test name.
///
/// Rust module paths are already a hierarchy whose segments are portable path
/// components, so each segment becomes one directory level. Callers only pass
/// `concat!(module_path!(), "::", name)`, and validation keeps an unexpected
/// value from escaping the scratch root.
pub(super) fn scratch_target_dir(
    base_target_dir: &Utf8Path,
    qualified_test: &str,
) -> Result<Utf8PathBuf, VerificationError> {
    let mut path = base_target_dir.join(SCRATCH_ROOT);
    for segment in qualified_test.split("::") {
        if !is_portable_component(segment) {
            return Err(VerificationError::InvalidTestName(
                qualified_test.to_owned(),
            ));
        }
        path.push(segment);
    }
    Ok(path)
}

/// Whether `segment` is safe to join as a single directory level everywhere.
///
/// Accepts ordinary Rust identifier characters plus raw-identifier `#` and
/// hyphens, and rejects empty segments, dot components, separators, drive
/// punctuation and control characters.
fn is_portable_component(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '_' | '-' | '#'))
}

/// Match the standard runner budget. The runner still owns its earlier deadline.
const LOCK_BUDGET: Duration = Duration::from_secs(1800);

/// Acquire both or neither so an ordinary build can always make progress.
pub(super) fn acquire_pair(
    root: &Utf8Path,
    names: [&str; 2],
) -> Result<[ScratchDirectory; 2], VerificationError> {
    let [first, second] = names;
    if scratch_target_dir(root, first)? == scratch_target_dir(root, second)? {
        return Err(VerificationError::InvalidTestName(second.to_owned()));
    }
    wait_for_scratch(|| try_pair(root, names), LOCK_BUDGET)
}

/// A busy second file drops the first guard before the next attempt.
pub(super) fn try_pair(
    root: &Utf8Path,
    [first, second]: [&str; 2],
) -> Result<[ScratchDirectory; 2], VerificationError> {
    Ok([
        ScratchDirectory::try_acquire(root, first)?,
        ScratchDirectory::try_acquire(root, second)?,
    ])
}

/// Retry only advisory lock contention and preserve the failing file path.
pub(super) fn wait_for_scratch<T>(
    mut attempt: impl FnMut() -> Result<T, VerificationError>,
    budget: Duration,
) -> Result<T, VerificationError> {
    let start = Instant::now();
    loop {
        let path = match attempt() {
            Err(VerificationError::ScratchDirectory { path, source })
                if source.kind() == io::ErrorKind::WouldBlock =>
            {
                path
            }
            result => return result,
        };
        let remaining = budget.saturating_sub(start.elapsed());
        thread::sleep(remaining.min(Duration::from_millis(100)));
        if start.elapsed() >= budget {
            return Err(scratch_error(&path, io::ErrorKind::TimedOut.into()));
        }
    }
}
