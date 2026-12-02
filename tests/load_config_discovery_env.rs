//! Integration tests for configuration discovery through an injected
//! environment.
//!
//! These tests prove that the library-facing loader reads every discovery
//! input from the supplied `mockable::Env`, so embedders and tests can resolve
//! configuration without mutating process-wide state or reading the host's
//! user configuration.

mod load_config_discovery_helpers;

use std::process::Command;
use std::thread;

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use podbot::config::{ConfigLoadOptions, load_config_with_env};
use rstest::rstest;

use crate::load_config_discovery_helpers::{DiscoveryTree, env_with};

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
    // A privileged process can bypass mode bits, which this test cannot
    // observe. Fail explicitly rather than pass without asserting the denial.
    assert!(
        dir.read_to_string("unreadable-selector.toml").is_err(),
        "this test requires mode-000 enforcement; run it as an unprivileged user"
    );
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

    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())
        .expect("the fixture root should open");
    dir.create_dir("blocked")
        .expect("the blocked directory should be created");
    dir.write("blocked/config.toml", "image = \"blocked:v1\"\n")
        .expect("the blocked selector should be written");
    let blocked_file = tree.path("blocked").join("config.toml");
    dir.set_permissions("blocked", Permissions::from_mode(0o000))
        .expect("the selector parent should be made unsearchable");
    // A privileged process can bypass mode bits, which this test cannot
    // observe. Fail explicitly rather than pass without asserting the denial.
    let is_blocked = dir.read_to_string("blocked/config.toml").is_err();
    if !is_blocked {
        dir.set_permissions("blocked", Permissions::from_mode(0o700))
            .expect("the selector parent permissions should be restored");
    }
    assert!(
        is_blocked,
        "this test requires mode-000 enforcement; run it as an unprivileged user"
    );
    let env = env_with(&[
        ("PODBOT_CONFIG_PATH", blocked_file.as_str()),
        ("XDG_CONFIG_HOME", tree.xdg_config_home.as_str()),
        ("XDG_CONFIG_DIRS", tree.xdg_config_dirs.as_str()),
        ("HOME", tree.home.as_str()),
    ]);

    let result = load_config_with_env(&env, &ConfigLoadOptions::default());

    dir.set_permissions("blocked", Permissions::from_mode(0o700))
        .expect("the selector parent permissions should be restored");

    let error = result.expect_err("a metadata failure must fail the load");
    assert!(
        error.to_string().contains("failed to inspect"),
        "the selector metadata failure must remain visible: {error}"
    );
}

#[cfg(unix)]
#[rstest]
fn unsearchable_hint_parent_is_reported() {
    use cap_std::fs::{Permissions, PermissionsExt};

    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())
        .expect("the fixture root should open");
    dir.create_dir("hint-blocked")
        .expect("the hint directory should be created");
    dir.write("hint-blocked/config.toml", "image = \"hint:v1\"\n")
        .expect("the hint file should be written");
    let hint = tree.path("hint-blocked").join("config.toml");
    dir.set_permissions("hint-blocked", Permissions::from_mode(0o000))
        .expect("the hint parent should be made unsearchable");
    // A privileged process can bypass mode bits, which this test cannot
    // observe. Fail explicitly rather than pass without asserting the denial.
    let is_blocked = dir.read_to_string("hint-blocked/config.toml").is_err();
    if !is_blocked {
        dir.set_permissions("hint-blocked", Permissions::from_mode(0o700))
            .expect("the hint parent permissions should be restored");
    }
    assert!(
        is_blocked,
        "this test requires mode-000 enforcement; run it as an unprivileged user"
    );
    let options = ConfigLoadOptions {
        config_path_hint: Some(hint),
        ..ConfigLoadOptions::default()
    };

    let result = load_config_with_env(&tree.env(), &options);

    dir.set_permissions("hint-blocked", Permissions::from_mode(0o700))
        .expect("the hint parent permissions should be restored");

    let error = result.expect_err("a hint metadata failure must fail the load");
    assert!(
        error
            .to_string()
            .contains("failed to inspect configuration path"),
        "the hint metadata failure must remain visible: {error}"
    );
}
