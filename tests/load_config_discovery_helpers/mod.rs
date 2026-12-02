//! Shared fixtures for configuration discovery integration tests.

use std::collections::HashMap;
use std::io;

#[cfg(unix)]
use camino::Utf8Path;
use camino::Utf8PathBuf;
use cap_std::ambient_authority;
use cap_std::fs::Dir;
#[cfg(unix)]
use cap_std::fs::{Permissions, PermissionsExt};
use mockable::MockEnv;
use tempfile::TempDir;

/// Build a mock environment from the supplied name/value pairs.
pub(crate) fn env_with(values: &[(&str, &str)]) -> MockEnv {
    let map: HashMap<String, String> = values
        .iter()
        .map(|(key, value)| (String::from(*key), String::from(*value)))
        .collect();
    let mut env = MockEnv::new();
    env.expect_string()
        .returning(move |key| map.get(key).cloned());
    env
}

/// Fixture directory holding the user XDG configuration root.
const XDG_CONFIG_HOME_DIR: &str = "xdg-config-home";

/// Fixture directory holding the system XDG configuration roots.
const XDG_CONFIG_DIRS_DIR: &str = "xdg-config-dirs";

/// Fixture directory standing in for the user's home.
const HOME_DIR: &str = "home";

/// Application configuration directory beneath the user XDG root.
const APP_CONFIG_DIR: &str = "xdg-config-home/podbot";

/// Application configuration file beneath the user XDG root.
const APP_CONFIG_FILE: &str = "xdg-config-home/podbot/config.toml";

/// A temporary discovery tree with an optional application configuration file.
pub(crate) struct DiscoveryTree {
    /// Owner that removes the temporary directories when the test ends.
    _root: TempDir,

    /// Valid UTF-8 path to the fixture root.
    pub(crate) root_path: Utf8PathBuf,

    /// User XDG configuration root named by `XDG_CONFIG_HOME`.
    pub(crate) xdg_config_home: Utf8PathBuf,

    /// System XDG configuration roots named by `XDG_CONFIG_DIRS`.
    pub(crate) xdg_config_dirs: Utf8PathBuf,

    /// Home directory named by `HOME`.
    pub(crate) home: Utf8PathBuf,
}

impl DiscoveryTree {
    /// Create the tree, optionally writing `content` to the user XDG
    /// application configuration file.
    pub(crate) fn new(config_content: Option<&str>) -> io::Result<Self> {
        let root = TempDir::new()?;
        let root_path = Utf8PathBuf::try_from(root.path().to_path_buf())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let dir = Dir::open_ambient_dir(&root_path, ambient_authority())?;
        dir.create_dir_all(XDG_CONFIG_DIRS_DIR)?;
        dir.create_dir_all(HOME_DIR)?;
        if let Some(content) = config_content {
            dir.create_dir_all(APP_CONFIG_DIR)?;
            dir.write(APP_CONFIG_FILE, content)?;
        }

        Ok(Self {
            xdg_config_home: root_path.join(XDG_CONFIG_HOME_DIR),
            xdg_config_dirs: root_path.join(XDG_CONFIG_DIRS_DIR),
            home: root_path.join(HOME_DIR),
            root_path,
            _root: root,
        })
    }

    /// Return a path inside the fixture root.
    pub(crate) fn path(&self, name: &str) -> Utf8PathBuf {
        self.root_path.join(name)
    }

    /// Write `content` to `name` beneath the fixture root.
    pub(crate) fn write(&self, name: &str, content: &str) -> io::Result<()> {
        let dir = Dir::open_ambient_dir(&self.root_path, ambient_authority())?;
        dir.write(name, content)
    }

    /// Write `content` to `name` beneath the fixture home directory.
    pub(crate) fn write_in_home(&self, name: &str, content: &str) -> io::Result<()> {
        let dir = Dir::open_ambient_dir(&self.home, ambient_authority())?;
        dir.write(name, content)
    }

    /// Build an environment that names this tree's discovery directories.
    pub(crate) fn env(&self) -> MockEnv {
        env_with(&[
            ("XDG_CONFIG_HOME", self.xdg_config_home.as_str()),
            ("XDG_CONFIG_DIRS", self.xdg_config_dirs.as_str()),
            ("HOME", self.home.as_str()),
        ])
    }

    /// Build this tree's environment with `PODBOT_CONFIG_PATH` set.
    pub(crate) fn env_with_selector(&self, selector: &str) -> MockEnv {
        env_with(&[
            ("PODBOT_CONFIG_PATH", selector),
            ("XDG_CONFIG_HOME", self.xdg_config_home.as_str()),
            ("XDG_CONFIG_DIRS", self.xdg_config_dirs.as_str()),
            ("HOME", self.home.as_str()),
        ])
    }

    /// Create the blocked configuration described by `config`.
    ///
    /// The denial is probed by reading the protected file through the fixture
    /// root; an `O_PATH` directory open succeeds even when traversal is
    /// denied. Permissions are restored when the denial is not observable so
    /// the tree can still be removed.
    #[cfg(unix)]
    pub(crate) fn block_config(&self, config: BlockedConfig<'_>) -> io::Result<BlockedDir> {
        let BlockedConfig { directory, content } = config;
        let dir = Dir::open_ambient_dir(&self.root_path, ambient_authority())?;
        dir.create_dir(directory)?;
        let relative = format!("{directory}/config.toml");
        dir.write(&relative, content)?;
        dir.set_permissions(directory, Permissions::from_mode(0o000))?;
        let is_blocked = dir.read_to_string(&relative).is_err();
        if !is_blocked {
            dir.set_permissions(directory, Permissions::from_mode(0o700))?;
        }

        Ok(BlockedDir {
            root: self.root_path.clone(),
            name: String::from(directory),
            file: self.root_path.join(relative),
            is_blocked,
        })
    }
}

/// Directory name and content for a blocked configuration fixture.
#[cfg(unix)]
#[derive(Clone, Copy)]
pub(crate) struct BlockedConfig<'a> {
    /// Directory name below the fixture root.
    pub(crate) directory: &'a str,

    /// Configuration file content.
    pub(crate) content: &'a str,
}

/// A configuration directory whose search permission is denied.
#[cfg(unix)]
pub(crate) struct BlockedDir {
    /// Fixture root used to restore permissions.
    root: Utf8PathBuf,

    /// Directory name below the fixture root.
    name: String,

    /// Configuration file below the blocked directory.
    file: Utf8PathBuf,

    /// Whether this process observes the permission denial.
    is_blocked: bool,
}

#[cfg(unix)]
impl BlockedDir {
    /// Return the configuration file below the blocked directory.
    pub(crate) fn file(&self) -> &Utf8Path {
        &self.file
    }

    /// Report whether this process observes the permission denial.
    pub(crate) fn is_blocked(&self) -> bool {
        self.is_blocked
    }

    /// Restore search permission on the blocked directory.
    pub(crate) fn restore(&self) -> io::Result<()> {
        let dir = Dir::open_ambient_dir(&self.root, ambient_authority())?;
        dir.set_permissions(&self.name, Permissions::from_mode(0o700))
    }
}
