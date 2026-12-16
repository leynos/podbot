//! Bind mounts for container creation.
//!
//! A mount names an absolute host source and an absolute container target.
//! Both are validated at construction so the create path can treat a mount as
//! a trusted value object.

use camino::{Utf8Path, Utf8PathBuf};

use crate::error::{ConfigError, PodbotError};

/// A bind mount from a host path into a container.
///
/// Both paths must be absolute. Read-only mounts are used for secrets that the
/// container should observe but never modify.
///
/// # Examples
///
/// ```
/// use podbot::engine::BindMount;
///
/// let mount = BindMount::read_only("/run/user/1000/podbot/session", "/run/secrets/podbot")?;
/// assert!(mount.is_read_only());
/// # Ok::<(), podbot::error::PodbotError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindMount {
    source: Utf8PathBuf,
    target: Utf8PathBuf,
    read_only: bool,
}

impl BindMount {
    /// Create a bind mount from absolute host and container paths.
    ///
    /// # Parameters
    /// - `source`: Absolute path in the host filesystem, the side the engine
    ///   resolves when it creates the mount. It is the host source, never the
    ///   container target.
    /// - `target`: Absolute path inside the container where `source` appears.
    /// - `read_only`: Whether the container is prohibited from writing through
    ///   the mount.
    ///
    /// # Returns
    /// A validated mount with both paths preserved exactly.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::InvalidValue` when either path is empty, relative,
    /// or carries surrounding whitespace.
    pub fn new(
        source: impl Into<Utf8PathBuf>,
        target: impl Into<Utf8PathBuf>,
        read_only: bool,
    ) -> Result<Self, PodbotError> {
        let validated_source = validate_absolute_path(&source.into(), "mount.source")?;
        let validated_target = validate_absolute_path(&target.into(), "mount.target")?;

        Ok(Self {
            source: validated_source,
            target: validated_target,
            read_only,
        })
    }

    /// Create a read-only bind mount.
    ///
    /// # Parameters
    /// - `source`: Absolute host path the engine resolves.
    /// - `target`: Absolute container path where the source appears.
    ///
    /// # Returns
    /// A validated mount the container cannot write to.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::InvalidValue` when either path is empty or
    /// relative.
    pub fn read_only(
        source: impl Into<Utf8PathBuf>,
        target: impl Into<Utf8PathBuf>,
    ) -> Result<Self, PodbotError> {
        Self::new(source, target, true)
    }

    /// Create a read-write bind mount.
    ///
    /// # Parameters
    /// - `source`: Absolute host path the engine resolves.
    /// - `target`: Absolute container path where the source appears.
    ///
    /// # Returns
    /// A validated mount the container may write to.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::InvalidValue` when either path is empty or
    /// relative.
    pub fn read_write(
        source: impl Into<Utf8PathBuf>,
        target: impl Into<Utf8PathBuf>,
    ) -> Result<Self, PodbotError> {
        Self::new(source, target, false)
    }

    /// Return the absolute host source path.
    ///
    /// # Returns
    /// The host path, unchanged from construction.
    #[must_use]
    pub const fn source(&self) -> &Utf8PathBuf {
        &self.source
    }

    /// Return the absolute container target path.
    ///
    /// # Returns
    /// The in-container path, unchanged from construction.
    #[must_use]
    pub const fn target(&self) -> &Utf8PathBuf {
        &self.target
    }

    /// Return whether the mount is read-only.
    ///
    /// # Returns
    /// `true` when the container cannot write through the mount.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.read_only
    }
}

/// Require bind-mount paths to be absolute.
///
/// The value is preserved exactly. Trimming would silently redirect
/// `/srv/session ` to `/srv/session`, which is a different directory, so
/// surrounding whitespace is rejected rather than discarded.
fn validate_absolute_path(
    path: &Utf8Path,
    field: &'static str,
) -> Result<Utf8PathBuf, PodbotError> {
    let value = path.as_str();

    if value.trim().is_empty() || !value.starts_with('/') {
        return Err(ConfigError::InvalidValue {
            field: String::from(field),
            reason: String::from("expected an absolute path"),
        }
        .into());
    }

    if value != value.trim() || value.contains('\0') {
        return Err(ConfigError::InvalidValue {
            field: String::from(field),
            reason: String::from("expected a path without surrounding whitespace"),
        }
        .into());
    }

    Ok(Utf8PathBuf::from(value))
}
