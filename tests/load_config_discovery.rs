//! Integration tests for configuration discovery through the public loader.
//!
//! Each test injects the discovery environment and controls every filesystem
//! location that environment names, so the result never depends on the host's
//! home or XDG directories.

mod bounded_process;
mod load_config_discovery_helpers;

use std::process::Command;
use std::time::Duration;

use crate::bounded_process::run_with_deadline;
use crate::load_config_discovery_helpers::{
    TempDirUtf8, env_with, temp_config_tree, temp_dir, temp_subdirectory, write_config,
};
use camino::Utf8Path;
use mockable::MockEnv;
use podbot::config::{ConfigLoadOptions, load_config_with_env};
use rstest::{fixture, rstest};

/// Environment marker used to run the defaults case in a child process.
const DEFAULTS_CHILD_MARKER: &str = "PODBOT_DISCOVERY_DEFAULTS_CHILD";

/// Temporary locations that keep every injected discovery input controlled.
struct Locations {
    xdg_home: TempDirUtf8,
    xdg_dirs: TempDirUtf8,
    home: TempDirUtf8,
}

impl Locations {
    /// Create three empty temporary directories.
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            xdg_home: temp_dir()?,
            xdg_dirs: temp_dir()?,
            home: temp_dir()?,
        })
    }

    /// Return the injected XDG configuration home.
    fn xdg_home(&self) -> &Utf8Path {
        self.xdg_home.path()
    }

    /// Return the injected home directory.
    fn home(&self) -> &Utf8Path {
        self.home.path()
    }

    /// Build an environment that names `xdg_home` and the fixed directories.
    fn env_with_home(&self, xdg_home: &Utf8Path) -> MockEnv {
        closed_env(xdg_home, self.xdg_dirs.path(), self.home.path())
    }

    /// Build an environment that names this fixture's XDG home.
    fn env(&self) -> MockEnv {
        self.env_with_home(self.xdg_home.path())
    }
}

/// Fixture providing empty, controlled discovery locations.
#[fixture]
fn locations() -> Locations {
    Locations::new().expect("temporary discovery locations should be created")
}

/// Options that permit automatic discovery with no explicit hint.
fn discovering() -> ConfigLoadOptions {
    ConfigLoadOptions {
        discover_config: true,
        ..ConfigLoadOptions::default()
    }
}

/// Build an environment whose discovery inputs are fully controlled.
fn closed_env(xdg_home: &Utf8Path, xdg_dirs: &Utf8Path, home: &Utf8Path) -> MockEnv {
    env_with(&[
        ("XDG_CONFIG_HOME", xdg_home.as_str()),
        ("XDG_CONFIG_DIRS", xdg_dirs.as_str()),
        ("HOME", home.as_str()),
        ("USERPROFILE", home.as_str()),
    ])
}

/// Which controlled location receives a discovered configuration file.
#[derive(Clone, Copy)]
enum Location {
    XdgHome,
    Home,
}

/// A file in either controlled location is discovered.
#[cfg(unix)]
#[rstest]
#[case::xdg(Location::XdgHome, "podbot/config.toml", "xdg-image")]
#[case::home(Location::Home, ".podbot.toml", "home-image")]
fn injected_location_file_is_discovered(
    locations: Locations,
    #[case] location: Location,
    #[case] relative: &str,
    #[case] expected_image: &str,
) {
    let directory = match location {
        Location::XdgHome => locations.xdg_home(),
        Location::Home => locations.home(),
    };
    write_config(
        directory,
        relative,
        &format!("image = \"{expected_image}\"\n"),
    )
    .expect("configuration should be written");

    let config =
        load_config_with_env(&locations.env(), &discovering()).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some(expected_image));
}

/// Two injected environments discover their own files without cross-talk.
#[cfg(unix)]
#[rstest]
fn injected_environments_discover_independently(locations: Locations) {
    let xdg_b = temp_config_tree("podbot/config.toml", "image = \"image-b\"\n")
        .expect("second XDG tree should be created");
    write_config(
        locations.xdg_home(),
        "podbot/config.toml",
        "image = \"image-a\"\n",
    )
    .expect("first XDG configuration should be written");
    let env_a = locations.env();
    let env_b = locations.env_with_home(xdg_b.base());
    let options = discovering();

    let config_a = load_config_with_env(&env_a, &options).expect("first discovery should succeed");
    let config_b = load_config_with_env(&env_b, &options).expect("second discovery should succeed");

    assert_eq!(config_a.image.as_deref(), Some("image-a"));
    assert_eq!(config_b.image.as_deref(), Some("image-b"));
}

/// An XDG file wins when the home dotfile also exists.
#[cfg(unix)]
#[rstest]
fn injected_xdg_file_wins_over_home_dotfile(locations: Locations) {
    write_config(
        locations.xdg_home(),
        "podbot/config.toml",
        "image = \"xdg-image\"\n",
    )
    .expect("XDG configuration should be written");
    write_config(locations.home(), ".podbot.toml", "image = \"home-image\"\n")
        .expect("home configuration should be written");

    let config =
        load_config_with_env(&locations.env(), &discovering()).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("xdg-image"));
}

/// An existing explicit hint wins over a discovered file.
#[cfg(unix)]
#[rstest]
fn existing_config_hint_wins_over_discovered_file(locations: Locations) {
    let hint = temp_config_tree("hint.toml", "image = \"hint-image\"\n")
        .expect("temporary hint tree should be created");
    write_config(
        locations.xdg_home(),
        "podbot/config.toml",
        "image = \"xdg-image\"\n",
    )
    .expect("XDG configuration should be written");
    let options = ConfigLoadOptions {
        config_path_hint: Some(hint.entry().to_path_buf()),
        ..discovering()
    };

    let config =
        load_config_with_env(&locations.env(), &options).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("hint-image"));
}

/// A malformed selected file fails even when a valid candidate exists.
#[cfg(unix)]
#[rstest]
fn malformed_selected_file_fails_with_valid_candidate(locations: Locations) {
    let malformed = temp_config_tree("malformed.toml", "image = [unclosed\n")
        .expect("temporary malformed tree should be created");
    write_config(
        locations.xdg_home(),
        "podbot/config.toml",
        "image = \"xdg-image\"\n",
    )
    .expect("XDG configuration should be written");
    let options = ConfigLoadOptions {
        config_path_hint: Some(malformed.entry().to_path_buf()),
        ..discovering()
    };

    let result = load_config_with_env(&locations.env(), &options);

    assert!(
        result.is_err(),
        "a malformed selected file must fail rather than fall back"
    );
}

/// Two injected environments discover their own files concurrently.
#[cfg(unix)]
#[rstest]
fn injected_environments_discover_independently_in_parallel(locations: Locations) {
    let xdg_b = temp_config_tree("podbot/config.toml", "image = \"image-b\"\n")
        .expect("second XDG tree should be created");
    write_config(
        locations.xdg_home(),
        "podbot/config.toml",
        "image = \"image-a\"\n",
    )
    .expect("first XDG configuration should be written");
    let env_a = locations.env();
    let env_b = locations.env_with_home(xdg_b.base());
    let options = discovering();

    let (result_a, result_b) = std::thread::scope(|scope| {
        let first = scope.spawn(|| load_config_with_env(&env_a, &options));
        let second = scope.spawn(|| load_config_with_env(&env_b, &options));
        (
            first.join().expect("first discovery thread should finish"),
            second
                .join()
                .expect("second discovery thread should finish"),
        )
    });

    let config_a = result_a.expect("first discovery should succeed");
    let config_b = result_b.expect("second discovery should succeed");
    assert_eq!(config_a.image.as_deref(), Some("image-a"));
    assert_eq!(config_b.image.as_deref(), Some("image-b"));
}

/// A missing explicit hint still falls back to injected discovery.
#[cfg(unix)]
#[rstest]
fn missing_config_hint_falls_back_to_injected_discovery(locations: Locations) {
    write_config(
        locations.xdg_home(),
        "podbot/config.toml",
        "image = \"fallback-image\"\n",
    )
    .expect("XDG configuration should be written");
    let options = ConfigLoadOptions {
        config_path_hint: Some("/nonexistent/podbot-config.toml".into()),
        ..discovering()
    };

    let config = load_config_with_env(&locations.env(), &options)
        .expect("fallback discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("fallback-image"));
}

/// A selected path that cannot be read as a file is an error, not a fallback.
#[rstest]
fn selected_directory_is_rejected() {
    let tree = temp_subdirectory("config.toml").expect("temporary directory should be created");
    let options = ConfigLoadOptions {
        config_path_hint: Some(tree.entry().to_path_buf()),
        discover_config: false,
        ..ConfigLoadOptions::default()
    };

    let result = load_config_with_env(&env_with(&[]), &options);

    assert!(result.is_err(), "reading a directory as TOML must fail");
}

/// Discovery with no candidate files keeps the built-in defaults.
///
/// The builder adds the discovery source's working directory as a project
/// root, and an unpinned source reports the process working directory. A
/// `.podbot.toml` in the package root would therefore be discovered. Run the
/// assertion in a child process whose working directory is an empty temporary
/// directory, leaving production discovery and this process's directory
/// untouched.
#[rstest]
fn injected_discovery_without_files_uses_defaults() {
    if std::env::var_os(DEFAULTS_CHILD_MARKER).is_some() {
        assert_default_discovery();
        return;
    }

    let working_dir = temp_dir().expect("temporary working directory should be created");
    let mut command =
        Command::new(std::env::current_exe().expect("test executable should resolve"));
    command
        .args([
            "--exact",
            "injected_discovery_without_files_uses_defaults",
            "--nocapture",
        ])
        .env(DEFAULTS_CHILD_MARKER, "1")
        .current_dir(working_dir.path());
    let output = run_with_deadline(&mut command, Duration::from_secs(60))
        .expect("child defaults test should run");

    assert!(output.status.success(), "child defaults test should pass");
}

/// Assert that empty controlled discovery locations yield the built-in defaults.
///
/// `XDG_CONFIG_DIRS` is deliberately absent: injected discovery must not fall
/// back to the implicit `/etc/xdg` default that `OrthoConfig` adds for an absent
/// or empty list.
fn assert_default_discovery() {
    let xdg_home = temp_dir().expect("temporary XDG home should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env = env_with(&[
        ("XDG_CONFIG_HOME", xdg_home.path().as_str()),
        ("HOME", home.path().as_str()),
        ("USERPROFILE", home.path().as_str()),
    ]);

    let config = load_config_with_env(&env, &discovering()).expect("discovery should succeed");

    assert!(config.image.is_none());
    assert!(config.engine_socket.is_none());
}
