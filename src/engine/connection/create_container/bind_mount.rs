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
    /// carries surrounding whitespace, or contains a NUL byte. The reason
    /// distinguishes surrounding whitespace from NUL bytes and an absolute-path
    /// failure.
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
    /// Returns `ConfigError::InvalidValue` when either path is empty, relative,
    /// carries surrounding whitespace, or contains a NUL byte.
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
    /// Returns `ConfigError::InvalidValue` when either path is empty, relative,
    /// carries surrounding whitespace, or contains a NUL byte.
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
    let trimmed = value.trim();

    if trimmed.is_empty() {
        return Err(invalid_path(field, "expected an absolute path"));
    }
    if value != trimmed {
        return Err(invalid_path(
            field,
            "expected a path without surrounding whitespace",
        ));
    }
    if value.contains('\0') {
        return Err(invalid_path(field, "expected a path without NUL bytes"));
    }
    if !value.starts_with('/') {
        return Err(invalid_path(field, "expected an absolute path"));
    }

    Ok(Utf8PathBuf::from(value))
}

/// Build the validation failure for one mount path field.
fn invalid_path(field: &'static str, reason: &'static str) -> PodbotError {
    ConfigError::InvalidValue {
        field: String::from(field),
        reason: String::from(reason),
    }
    .into()
}

#[cfg(test)]
mod tests {
    //! Unit tests for bind-mount path validation and constructors.

    use super::*;
    use crate::error::{ConfigError, PodbotError};
    use rstest::rstest;

    fn assert_invalid(
        result: &Result<BindMount, PodbotError>,
        expected_field: &str,
        expected_reason: &str,
    ) {
        assert!(
            matches!(
                result,
                Err(PodbotError::Config(ConfigError::InvalidValue {
                    field,
                    reason,
                })) if field == expected_field && reason == expected_reason
            ),
            "expected InvalidValue({expected_field}, {expected_reason}), got {result:?}"
        );
    }

    #[rstest]
    #[case::empty_source("", "/run/secrets/podbot", "mount.source", "expected an absolute path")]
    #[case::empty_target("/srv/session", "", "mount.target", "expected an absolute path")]
    #[case::relative_source(
        "srv/session",
        "/run/secrets/podbot",
        "mount.source",
        "expected an absolute path"
    )]
    #[case::relative_target(
        "/srv/session",
        "run/secrets/podbot",
        "mount.target",
        "expected an absolute path"
    )]
    #[case::leading_whitespace(
        " /srv/session",
        "/run/secrets/podbot",
        "mount.source",
        "expected a path without surrounding whitespace"
    )]
    #[case::trailing_whitespace(
        "/srv/session ",
        "/run/secrets/podbot",
        "mount.source",
        "expected a path without surrounding whitespace"
    )]
    #[case::nul_source(
        "/srv/\0session",
        "/run/secrets/podbot",
        "mount.source",
        "expected a path without NUL bytes"
    )]
    #[case::nul_target(
        "/srv/session",
        "/run/secrets\0/podbot",
        "mount.target",
        "expected a path without NUL bytes"
    )]
    fn invalid_paths_are_rejected(
        #[case] source: &str,
        #[case] target: &str,
        #[case] expected_field: &str,
        #[case] expected_reason: &str,
    ) {
        let result = BindMount::new(source, target, false);

        assert_invalid(&result, expected_field, expected_reason);
    }

    #[rstest]
    #[case::read_only(true)]
    #[case::read_write(false)]
    fn constructors_preserve_paths_and_access_mode(#[case] read_only: bool) {
        let mount = if read_only {
            BindMount::read_only("/srv/session", "/run/secrets/podbot")
        } else {
            BindMount::read_write("/srv/session", "/run/secrets/podbot")
        }
        .expect("valid paths should build a mount");

        assert_eq!(mount.source().as_str(), "/srv/session");
        assert_eq!(mount.target().as_str(), "/run/secrets/podbot");
        assert_eq!(mount.is_read_only(), read_only);
    }

    #[rstest]
    fn constructors_validate_their_paths() {
        let source_failure = BindMount::read_only("relative", "/run/secrets/podbot");
        assert_invalid(&source_failure, "mount.source", "expected an absolute path");

        let target_failure = BindMount::read_write("/srv/session", "relative");
        assert_invalid(&target_failure, "mount.target", "expected an absolute path");
    }
}
