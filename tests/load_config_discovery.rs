//! Integration tests for configuration discovery through the public loader.
//!
//! Each test injects the discovery environment and controls every filesystem
//! location that environment names, so the result never depends on the host's
//! home or XDG directories.

mod load_config_discovery_helpers;

use std::process::Command;

use crate::load_config_discovery_helpers::{
    env_with, temp_config_tree, temp_dir, temp_subdirectory,
};
use camino::Utf8Path;
use mockable::MockEnv;
use podbot::config::{ConfigLoadOptions, load_config_with_env};
use rstest::rstest;

/// Environment marker used to run the defaults case in a child process.
const DEFAULTS_CHILD_MARKER: &str = "PODBOT_DISCOVERY_DEFAULTS_CHILD";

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

/// A file named by the injected XDG directory is discovered.
#[cfg(unix)]
#[rstest]
fn injected_xdg_file_is_discovered() {
    let xdg_home = temp_config_tree("podbot/config.toml", "image = \"xdg-image\"\n")
        .expect("temporary XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env = closed_env(xdg_home.base(), xdg_dirs.path(), home.path());

    let config = load_config_with_env(&env, &discovering()).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("xdg-image"));
}

/// A home dotfile is discovered when the XDG locations contain no file.
#[rstest]
fn injected_home_dotfile_is_discovered() {
    let xdg_home = temp_dir().expect("temporary XDG home should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_config_tree(".podbot.toml", "image = \"home-image\"\n")
        .expect("temporary home tree should be created");
    let env = closed_env(xdg_home.path(), xdg_dirs.path(), home.base());

    let config = load_config_with_env(&env, &discovering()).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("home-image"));
}

/// Two injected environments discover their own files without cross-talk.
#[cfg(unix)]
#[rstest]
fn injected_environments_discover_independently() {
    let xdg_a = temp_config_tree("podbot/config.toml", "image = \"image-a\"\n")
        .expect("first XDG tree should be created");
    let xdg_b = temp_config_tree("podbot/config.toml", "image = \"image-b\"\n")
        .expect("second XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env_a = closed_env(xdg_a.base(), xdg_dirs.path(), home.path());
    let env_b = closed_env(xdg_b.base(), xdg_dirs.path(), home.path());
    let options = discovering();

    let config_a = load_config_with_env(&env_a, &options).expect("first discovery should succeed");
    let config_b = load_config_with_env(&env_b, &options).expect("second discovery should succeed");

    assert_eq!(config_a.image.as_deref(), Some("image-a"));
    assert_eq!(config_b.image.as_deref(), Some("image-b"));
}

/// An XDG file wins when the home dotfile also exists.
#[cfg(unix)]
#[rstest]
fn injected_xdg_file_wins_over_home_dotfile() {
    let xdg_home = temp_config_tree("podbot/config.toml", "image = \"xdg-image\"\n")
        .expect("temporary XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_config_tree(".podbot.toml", "image = \"home-image\"\n")
        .expect("temporary home tree should be created");
    let env = closed_env(xdg_home.base(), xdg_dirs.path(), home.base());

    let config = load_config_with_env(&env, &discovering()).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("xdg-image"));
}

/// An existing explicit hint wins over a discovered file.
#[cfg(unix)]
#[rstest]
fn existing_config_hint_wins_over_discovered_file() {
    let hint = temp_config_tree("hint.toml", "image = \"hint-image\"\n")
        .expect("temporary hint tree should be created");
    let xdg_home = temp_config_tree("podbot/config.toml", "image = \"xdg-image\"\n")
        .expect("temporary XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env = closed_env(xdg_home.base(), xdg_dirs.path(), home.path());
    let options = ConfigLoadOptions {
        config_path_hint: Some(hint.entry().to_path_buf()),
        ..discovering()
    };

    let config = load_config_with_env(&env, &options).expect("discovery should succeed");

    assert_eq!(config.image.as_deref(), Some("hint-image"));
}

/// A malformed selected file fails even when a valid candidate exists.
#[cfg(unix)]
#[rstest]
fn malformed_selected_file_fails_with_valid_candidate() {
    let malformed = temp_config_tree("malformed.toml", "image = [unclosed\n")
        .expect("temporary malformed tree should be created");
    let xdg_home = temp_config_tree("podbot/config.toml", "image = \"xdg-image\"\n")
        .expect("temporary XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env = closed_env(xdg_home.base(), xdg_dirs.path(), home.path());
    let options = ConfigLoadOptions {
        config_path_hint: Some(malformed.entry().to_path_buf()),
        ..discovering()
    };

    let result = load_config_with_env(&env, &options);

    assert!(
        result.is_err(),
        "a malformed selected file must fail rather than fall back"
    );
}

/// Two injected environments discover their own files concurrently.
#[cfg(unix)]
#[rstest]
fn injected_environments_discover_independently_in_parallel() {
    let xdg_a = temp_config_tree("podbot/config.toml", "image = \"image-a\"\n")
        .expect("first XDG tree should be created");
    let xdg_b = temp_config_tree("podbot/config.toml", "image = \"image-b\"\n")
        .expect("second XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env_a = closed_env(xdg_a.base(), xdg_dirs.path(), home.path());
    let env_b = closed_env(xdg_b.base(), xdg_dirs.path(), home.path());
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
fn missing_config_hint_falls_back_to_injected_discovery() {
    let xdg_home = temp_config_tree("podbot/config.toml", "image = \"fallback-image\"\n")
        .expect("temporary XDG tree should be created");
    let xdg_dirs = temp_dir().expect("temporary XDG dirs should be created");
    let home = temp_dir().expect("temporary home should be created");
    let env = closed_env(xdg_home.base(), xdg_dirs.path(), home.path());
    let options = ConfigLoadOptions {
        config_path_hint: Some("/nonexistent/podbot-config.toml".into()),
        ..discovering()
    };

    let config = load_config_with_env(&env, &options).expect("fallback discovery should succeed");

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
    let status = Command::new(std::env::current_exe().expect("test executable should resolve"))
        .args([
            "--exact",
            "injected_discovery_without_files_uses_defaults",
            "--nocapture",
        ])
        .env(DEFAULTS_CHILD_MARKER, "1")
        .current_dir(working_dir.path())
        .status()
        .expect("child defaults test should start");

    assert!(status.success(), "child defaults test should pass");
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
