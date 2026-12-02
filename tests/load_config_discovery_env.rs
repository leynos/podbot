//! Integration tests for configuration discovery through an injected
//! environment.
//!
//! These tests prove that the library-facing loader reads every discovery
//! input from the supplied `mockable::Env`, so embedders and tests can resolve
//! configuration without mutating process-wide state or reading the host's
//! user configuration.

use std::collections::HashMap;
use std::io;
use std::process::Command;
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
fn injected_xdg_config_home_discovers_the_file() {
    let tree = DiscoveryTree::new(Some("image = \"from-xdg:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let env = tree.env();

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect("discovery from the injected XDG home should succeed");

    assert_eq!(
        config.image.as_deref(),
        Some("from-xdg:v1"),
        "the XDG configuration file named by the injected environment must load"
    );
}

#[rstest]
fn injected_home_dotfile_is_discovered() {
    let tree = DiscoveryTree::new(None).expect("the temporary discovery tree should be created");
    tree.write_in_home(".podbot.toml", "image = \"from-home:v1\"\n")
        .expect("the home dotfile should be written");
    let env = tree.env();

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect("discovery from the injected home should succeed");

    assert_eq!(
        config.image.as_deref(),
        Some("from-home:v1"),
        "the home dotfile named by the injected environment must load"
    );
}

#[rstest]
fn selected_directory_is_rejected() {
    let tree = DiscoveryTree::new(None).expect("the temporary discovery tree should be created");
    let directory = tree.path("config-dir");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())
        .expect("the fixture root should open");
    dir.create_dir("config-dir")
        .expect("the selected directory should be created");
    let env = env_with(&[("PODBOT_CONFIG_PATH", directory.as_str())]);

    let error = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect_err("a selected directory must fail rather than fall back");

    assert!(
        error.to_string().contains("failed to read"),
        "a directory read failure must remain visible: {error}"
    );
}

/// Marker set for the child process that pins the project-discovery root.
const ISOLATION_CHILD_MARKER: &str = "PODBOT_DISCOVERY_ISOLATION_CHILD";

#[rstest]
fn injected_environment_without_a_home_does_not_use_the_host() {
    if std::env::var_os(ISOLATION_CHILD_MARKER).is_some() {
        let env = env_with(&[]);
        let config = load_config_with_env(&env, &ConfigLoadOptions::default())
            .expect("discovery with no home should still resolve the defaults");

        assert!(
            config.image.is_none(),
            "an injected environment with no home or user XDG root must not read the host's user configuration"
        );
        return;
    }

    // Pin the process working directory so a project-root `.podbot.toml` in
    // the checkout cannot satisfy discovery and make this assertion flaky.
    let tree = DiscoveryTree::new(None).expect("the temporary discovery tree should be created");
    // Populate the process HOME with a valid configuration. The injected
    // environment omits HOME, so reading it would be a host fallback; the
    // assertion would fail if the closed source ever consulted it.
    let host = DiscoveryTree::new(None).expect("the host discovery tree should be created");
    host.write_in_home(".podbot.toml", "image = \"host-home:v1\"\n")
        .expect("the host configuration should be written");
    let output =
        Command::new(std::env::current_exe().expect("the test binary path should resolve"))
            .args([
                "--exact",
                "injected_environment_without_a_home_does_not_use_the_host",
                "--nocapture",
            ])
            .current_dir(&tree.root_path)
            .env(ISOLATION_CHILD_MARKER, "1")
            .env("HOME", host.home.as_str())
            .output()
            .expect("the isolation child should run");

    assert!(
        output.status.success(),
        "the isolation child failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("1 passed"),
        "the isolation child must run exactly one test: {stdout}"
    );
}

#[rstest]
fn parallel_injected_environments_do_not_cross_talk() {
    let first = DiscoveryTree::new(Some("image = \"first:v1\"\n"))
        .expect("the first tree should be created");
    let second = DiscoveryTree::new(Some("image = \"second:v1\"\n"))
        .expect("the second tree should be created");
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

    let first_config = first_result.expect("the first injected load should succeed");
    let second_config = second_result.expect("the second injected load should succeed");
    assert_eq!(first_config.image.as_deref(), Some("first:v1"));
    assert_eq!(second_config.image.as_deref(), Some("second:v1"));
}

#[rstest]
fn missing_env_selector_falls_back_to_discovery() {
    let tree = DiscoveryTree::new(Some("image = \"from-xdg:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let missing = tree.path("missing.toml");
    let env = env_with(&[
        ("PODBOT_CONFIG_PATH", missing.as_str()),
        ("XDG_CONFIG_HOME", tree.xdg_config_home.as_str()),
        ("XDG_CONFIG_DIRS", tree.xdg_config_dirs.as_str()),
        ("HOME", tree.home.as_str()),
    ]);

    let config = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect("a missing selector should fall back to discovery");

    assert_eq!(
        config.image.as_deref(),
        Some("from-xdg:v1"),
        "a missing PODBOT_CONFIG_PATH must fall back to discovery, matching the documented policy"
    );
}

#[rstest]
fn explicit_hint_suppresses_env_selector_and_discovery() {
    let tree = DiscoveryTree::new(Some("image = \"from-xdg:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let env_config = tree.path("env-config.toml");
    tree.write("env-config.toml", "image = \"from-env-selector:v1\"\n")
        .expect("the env-selected file should be written");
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

    let config = load_config_with_env(&env, &options)
        .expect("a supplied but missing hint should use discovery");

    assert_eq!(
        config.image.as_deref(),
        Some("from-xdg:v1"),
        "a supplied but missing hint must use discovery and ignore PODBOT_CONFIG_PATH"
    );
}

#[rstest]
fn malformed_env_selected_file_is_reported() {
    let tree = DiscoveryTree::new(None).expect("the temporary discovery tree should be created");
    let malformed = tree.path("malformed.toml");
    tree.write("malformed.toml", "this is not TOML {{{\n")
        .expect("the malformed file should be written");
    let env = env_with(&[("PODBOT_CONFIG_PATH", malformed.as_str())]);

    let error = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect_err("a malformed selected file must fail the load");

    assert!(
        error.to_string().contains("failed to parse"),
        "the parse failure must remain visible rather than falling back: {error}"
    );
}

#[rstest]
fn malformed_selector_fails_even_with_a_valid_automatic_candidate() {
    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let malformed = tree.path("malformed-selector.toml");
    tree.write("malformed-selector.toml", "this is not TOML {{{\n")
        .expect("the malformed selector should be written");
    let env = env_with(&[
        ("PODBOT_CONFIG_PATH", malformed.as_str()),
        ("XDG_CONFIG_HOME", tree.xdg_config_home.as_str()),
        ("XDG_CONFIG_DIRS", tree.xdg_config_dirs.as_str()),
        ("HOME", tree.home.as_str()),
    ]);

    let error = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect_err("the malformed explicit selector must fail closed");

    assert!(
        error.to_string().contains("failed to parse"),
        "the selected-file failure must not be hidden by automatic discovery: {error}"
    );
}

#[cfg(unix)]
#[rstest]
fn unreadable_selector_fails_even_with_a_valid_automatic_candidate() {
    use cap_std::fs::{Permissions, PermissionsExt};

    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let unreadable = tree.path("unreadable-selector.toml");
    tree.write("unreadable-selector.toml", "image = \"secret:v1\"\n")
        .expect("the unreadable selector should be written");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())
        .expect("the fixture root should open");
    dir.set_permissions("unreadable-selector.toml", Permissions::from_mode(0o000))
        .expect("the selector should be made unreadable");
    // A privileged process can bypass mode bits; skip rather than assert a
    // denial it cannot observe.
    if dir.read_to_string("unreadable-selector.toml").is_ok() {
        return;
    }
    let env = env_with(&[
        ("PODBOT_CONFIG_PATH", unreadable.as_str()),
        ("XDG_CONFIG_HOME", tree.xdg_config_home.as_str()),
        ("XDG_CONFIG_DIRS", tree.xdg_config_dirs.as_str()),
        ("HOME", tree.home.as_str()),
    ]);

    let error = load_config_with_env(&env, &ConfigLoadOptions::default())
        .expect_err("the unreadable explicit selector must fail closed");

    assert!(
        error.to_string().contains("failed to read"),
        "the selected-file read failure must not be hidden by automatic discovery: {error}"
    );
}

#[cfg(unix)]
#[rstest]
fn unsearchable_selector_parent_is_reported() {
    use cap_std::fs::{Permissions, PermissionsExt};

    let tree = DiscoveryTree::new(None).expect("the temporary discovery tree should be created");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())
        .expect("the fixture root should open");
    dir.create_dir("blocked")
        .expect("the blocked directory should be created");
    dir.write("blocked/config.toml", "image = \"blocked:v1\"\n")
        .expect("the blocked selector should be written");
    let blocked_file = tree.path("blocked").join("config.toml");
    dir.set_permissions("blocked", Permissions::from_mode(0o000))
        .expect("the selector parent should be made unsearchable");
    // A privileged process can bypass mode bits; skip rather than assert a
    // denial it cannot observe.
    if Dir::open_ambient_dir(tree.path("blocked"), ambient_authority()).is_ok() {
        dir.set_permissions("blocked", Permissions::from_mode(0o700))
            .expect("the selector parent permissions should be restored");
        return;
    }
    let env = env_with(&[("PODBOT_CONFIG_PATH", blocked_file.as_str())]);

    let result = load_config_with_env(&env, &ConfigLoadOptions::default());

    dir.set_permissions("blocked", Permissions::from_mode(0o700))
        .expect("the selector parent permissions should be restored");

    let error = result.expect_err("a metadata failure must fail the load");
    assert!(
        error.to_string().contains("failed to inspect"),
        "the selector metadata failure must remain visible: {error}"
    );
}
