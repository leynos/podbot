//! Integration tests for configuration discovery through an injected
//! environment.
//!
//! These tests prove that the library-facing loader reads every discovery
//! input from the supplied `mockable::Env`, so embedders and tests can resolve
//! configuration without mutating process-wide state or reading the host's
//! user configuration.

use std::collections::HashMap;
use std::error::Error;
use std::io;
use std::thread;

use camino::Utf8PathBuf;
use cap_std::ambient_authority;
use cap_std::fs::Dir;
use mockable::MockEnv;
use podbot::config::{ConfigLoadOptions, load_config_with_env};
use rstest::rstest;
use tempfile::TempDir;

/// Build a mock environment from the supplied name/value pairs.
fn env_with(values: &[(&str, &str)]) -> MockEnv {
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
struct DiscoveryTree {
    /// Owner that removes the temporary directories when the test ends.
    _root: TempDir,

    /// Valid UTF-8 path to the fixture root.
    root_path: Utf8PathBuf,

    /// User XDG configuration root named by `XDG_CONFIG_HOME`.
    xdg_config_home: Utf8PathBuf,

    /// System XDG configuration roots named by `XDG_CONFIG_DIRS`.
    xdg_config_dirs: Utf8PathBuf,

    /// Home directory named by `HOME`.
    home: Utf8PathBuf,
}

impl DiscoveryTree {
    /// Create the tree, optionally writing `content` to the user XDG
    /// application configuration file.
    fn new(config_content: Option<&str>) -> io::Result<Self> {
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
    fn path(&self, name: &str) -> Utf8PathBuf {
        self.root_path.join(name)
    }

    /// Write `content` to `name` beneath the fixture root.
    fn write(&self, name: &str, content: &str) -> io::Result<()> {
        let dir = Dir::open_ambient_dir(&self.root_path, ambient_authority())?;
        dir.write(name, content)
    }

    /// Write `content` to `name` beneath the fixture home directory.
    fn write_in_home(&self, name: &str, content: &str) -> io::Result<()> {
        let dir = Dir::open_ambient_dir(&self.home, ambient_authority())?;
        dir.write(name, content)
    }

    /// Build an environment that names this tree's discovery directories.
    fn env(&self) -> MockEnv {
        env_with(&[
            ("XDG_CONFIG_HOME", self.xdg_config_home.as_str()),
            ("XDG_CONFIG_DIRS", self.xdg_config_dirs.as_str()),
            ("HOME", self.home.as_str()),
        ])
    }
}

#[rstest]
fn injected_xdg_config_home_discovers_the_file() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(Some("image = \"from-xdg:v1\"\n"))?;
    let env = tree.env();

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())?;

    assert_eq!(
        config.image.as_deref(),
        Some("from-xdg:v1"),
        "the XDG configuration file named by the injected environment must load"
    );
    Ok(())
}

#[rstest]
fn injected_home_dotfile_is_discovered() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(None)?;
    tree.write_in_home(".podbot.toml", "image = \"from-home:v1\"\n")?;
    let env = tree.env();

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())?;

    assert_eq!(
        config.image.as_deref(),
        Some("from-home:v1"),
        "the home dotfile named by the injected environment must load"
    );
    Ok(())
}

#[rstest]
fn selected_directory_is_rejected() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(None)?;
    let directory = tree.path("config-dir");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())?;
    dir.create_dir("config-dir")?;
    let env = env_with(&[("PODBOT_CONFIG_PATH", directory.as_str())]);

    let error = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect_err("a selected directory must fail rather than fall back");

    assert!(
        error.to_string().contains("failed to read"),
        "a directory read failure must remain visible: {error}"
    );
    Ok(())
}

#[rstest]
fn injected_environment_without_a_home_does_not_use_the_host() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(None)?;
    let absent_system_dirs = tree.xdg_config_dirs.join("absent");
    let env = env_with(&[("XDG_CONFIG_DIRS", absent_system_dirs.as_str())]);

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())?;

    assert!(
        config.image.is_none(),
        "an injected environment with no home or user XDG root must not read the host's user configuration"
    );
    Ok(())
}

#[rstest]
fn parallel_injected_environments_do_not_cross_talk() -> Result<(), Box<dyn Error>> {
    let first = DiscoveryTree::new(Some("image = \"first:v1\"\n"))?;
    let second = DiscoveryTree::new(Some("image = \"second:v1\"\n"))?;
    let first_env = first.env();
    let second_env = second.env();
    let options = ConfigLoadOptions::default();

    let (first_result, second_result) = thread::scope(|scope| {
        let first_load = scope.spawn(|| load_config_with_env(&first_env, &options));
        let second_load = scope.spawn(|| load_config_with_env(&second_env, &options));
        (
            first_load
                .join()
                .expect("the first loader should not panic"),
            second_load
                .join()
                .expect("the second loader should not panic"),
        )
    });

    assert_eq!(first_result?.image.as_deref(), Some("first:v1"));
    assert_eq!(second_result?.image.as_deref(), Some("second:v1"));
    Ok(())
}

#[rstest]
fn missing_env_selector_falls_back_to_discovery() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(Some("image = \"from-xdg:v1\"\n"))?;
    let missing = tree.path("missing.toml");
    let env = env_with(&[
        ("PODBOT_CONFIG_PATH", missing.as_str()),
        ("XDG_CONFIG_HOME", tree.xdg_config_home.as_str()),
        ("XDG_CONFIG_DIRS", tree.xdg_config_dirs.as_str()),
        ("HOME", tree.home.as_str()),
    ]);

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())?;

    assert_eq!(
        config.image.as_deref(),
        Some("from-xdg:v1"),
        "a missing PODBOT_CONFIG_PATH must fall back to discovery, matching the documented policy"
    );
    Ok(())
}

#[rstest]
fn explicit_hint_suppresses_env_selector_and_discovery() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(Some("image = \"from-xdg:v1\"\n"))?;
    let env_config = tree.path("env-config.toml");
    tree.write("env-config.toml", "image = \"from-env-selector:v1\"\n")?;
    let env = env_with(&[
        ("PODBOT_CONFIG_PATH", env_config.as_str()),
        ("XDG_CONFIG_HOME", tree.xdg_config_home.as_str()),
        ("XDG_CONFIG_DIRS", tree.xdg_config_dirs.as_str()),
        ("HOME", tree.home.as_str()),
    ]);
    let missing_hint = tree.path("missing-hint.toml");
    let options = ConfigLoadOptions {
        config_path_hint: Some(missing_hint),
        ..ConfigLoadOptions::default()
    };

    let config = load_config_with_env(&env, &options)?;

    assert_eq!(
        config.image.as_deref(),
        Some("from-xdg:v1"),
        "a supplied but missing hint must use discovery and ignore PODBOT_CONFIG_PATH"
    );
    Ok(())
}

#[rstest]
fn malformed_env_selected_file_is_reported() -> Result<(), Box<dyn Error>> {
    let tree = DiscoveryTree::new(None)?;
    let malformed = tree.path("malformed.toml");
    tree.write("malformed.toml", "this is not TOML {{{\n")?;
    let env = env_with(&[("PODBOT_CONFIG_PATH", malformed.as_str())]);

    let error = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect_err("a malformed selected file must fail the load");

    assert!(
        error.to_string().contains("failed to parse"),
        "the parse failure must remain visible rather than falling back: {error}"
    );
    Ok(())
}
