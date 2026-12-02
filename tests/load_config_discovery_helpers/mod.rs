//! Helpers for configuration-discovery integration tests.
//!
//! Discovery tests control every environment input and every filesystem
//! location they name, so they never depend on the host's home directory or
//! its XDG configuration.

use std::io;

use camino::{Utf8Path, Utf8PathBuf};
use cap_std::ambient_authority;
use cap_std::fs_utf8::Dir;
use mockable::MockEnv;
use tempfile::TempDir;

/// Build an injected environment from the provided key/value pairs.
pub(crate) fn env_with(values: &[(&str, &str)]) -> MockEnv {
    let map: std::collections::HashMap<String, String> = values
        .iter()
        .map(|(key, value)| (String::from(*key), String::from(*value)))
        .collect();

    let mut env = MockEnv::new();
    env.expect_string()
        .returning(move |key| map.get(key).cloned());
    env
}

/// A temporary directory that keeps its handle alive and reports a UTF-8 path.
pub(crate) struct TempDirUtf8 {
    _temp: TempDir,
    path: Utf8PathBuf,
}

impl TempDirUtf8 {
    /// Return the directory path.
    #[must_use]
    pub(crate) fn path(&self) -> &Utf8Path {
        &self.path
    }
}

/// A temporary tree containing one named entry.
pub(crate) struct TempTree {
    root: TempDirUtf8,
    entry: Utf8PathBuf,
}

impl TempTree {
    /// Return the root directory path.
    #[must_use]
    pub(crate) fn base(&self) -> &Utf8Path {
        self.root.path()
    }

    /// Return the named entry beneath the root.
    #[must_use]
    pub(crate) fn entry(&self) -> &Utf8Path {
        &self.entry
    }
}

/// Create an empty temporary directory.
pub(crate) fn temp_dir() -> io::Result<TempDirUtf8> {
    let temp = TempDir::new()?;
    let path = utf8_path(temp.path())?;
    Ok(TempDirUtf8 { _temp: temp, path })
}

/// Write `content` to `relative_path` beneath an existing temporary directory.
pub(crate) fn write_config(
    directory: &Utf8Path,
    relative_path: &str,
    content: &str,
) -> io::Result<()> {
    let handle = Dir::open_ambient_dir(directory, ambient_authority())?;
    if let Some((parent, _)) = relative_path.rsplit_once('/') {
        handle.create_dir_all(parent)?;
    }
    handle.write(relative_path, content)
}

/// Create a temporary directory containing `relative_path` with `content`.
pub(crate) fn temp_config_tree(relative_path: &str, content: &str) -> io::Result<TempTree> {
    let root = temp_dir()?;
    write_config(root.path(), relative_path, content)?;
    let entry = root.path().join(relative_path);
    Ok(TempTree { root, entry })
}

/// Create a temporary directory containing an empty subdirectory `name`.
pub(crate) fn temp_subdirectory(name: &str) -> io::Result<TempTree> {
    let root = temp_dir()?;
    let handle = Dir::open_ambient_dir(root.path(), ambient_authority())?;
    handle.create_dir(name)?;
    let entry = root.path().join(name);
    Ok(TempTree { root, entry })
}

/// Convert a native temporary path to UTF-8 or report a clear test error.
fn utf8_path(path: &std::path::Path) -> io::Result<Utf8PathBuf> {
    Utf8PathBuf::try_from(path.to_path_buf()).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("temporary path is not valid UTF-8: {error}"),
        )
    })
}
