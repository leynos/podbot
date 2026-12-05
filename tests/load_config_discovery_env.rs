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

use camino::Utf8PathBuf;
use cap_std::ambient_authority;
use cap_std::fs::Dir;
use mockable::{DefaultEnv, Env};
use podbot::config::{ConfigLoadOptions, load_config_with_env};
use rstest::rstest;

use crate::load_config_discovery_helpers::{DiscoveryTree, FileSpec, env_with};

/// Assert that a configuration load failed with a message containing
/// `expected`.
fn assert_error_contains<T, E>(result: Result<T, E>, expected: &str)
where
    T: std::fmt::Debug,
    E: std::fmt::Display,
{
    let error = result.expect_err("the configuration load should fail");
    assert!(
        error.to_string().contains(expected),
        "expected {expected} in: {error}"
    );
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
    tree.write_in_home(FileSpec {
        name: ".podbot.toml",
        content: "image = \"from-home:v1\"\n",
    })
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
    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let directory = tree.path("config-dir");
    let dir = Dir::open_ambient_dir(&tree.root_path, ambient_authority())
        .expect("the fixture root should open");
    dir.create_dir("config-dir")
        .expect("the selected directory should be created");
    let env = tree.env_with_selector(directory.as_str());

    assert_error_contains(
        load_config_with_env(&env, &ConfigLoadOptions::default()),
        "failed to read",
    );
}

/// Marker set for the child process that pins the project-discovery root.
const ISOLATION_CHILD_MARKER: &str = "PODBOT_DISCOVERY_ISOLATION_CHILD";

/// Whether this process is the isolation child started by the parent test.
///
/// The marker can only travel through `Command::env`: libtest rejects unknown
/// arguments, so there is no command-line channel for the parent/child branch.
/// This harness is the composition root that supplies the ambient reader.
fn is_isolation_child() -> bool {
    DefaultEnv.string(ISOLATION_CHILD_MARKER).is_some()
}

#[rstest]
fn injected_environment_without_a_home_does_not_use_the_host() {
    if is_isolation_child() {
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
    host.write_in_home(FileSpec {
        name: ".podbot.toml",
        content: "image = \"host-home:v1\"\n",
    })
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
    let env = tree.env_with_selector(missing.as_str());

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
    tree.write(FileSpec {
        name: "env-config.toml",
        content: "image = \"from-env-selector:v1\"\n",
    })
    .expect("the env-selected file should be written");
    let env = tree.env_with_selector(env_config.as_str());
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
#[case::selector_only(None, "malformed.toml")]
#[case::with_automatic_candidate(Some("image = \"automatic:v1\"\n"), "malformed-selector.toml")]
fn malformed_selector_is_reported(#[case] config_content: Option<&str>, #[case] file_name: &str) {
    let tree =
        DiscoveryTree::new(config_content).expect("the temporary discovery tree should be created");
    let malformed = tree.path(file_name);
    tree.write(FileSpec {
        name: file_name,
        content: "this is not TOML {{{\n",
    })
    .expect("the malformed selector should be written");
    let env = tree.env_with_selector(malformed.as_str());

    assert_error_contains(
        load_config_with_env(&env, &ConfigLoadOptions::default()),
        "failed to parse",
    );
}

#[rstest]
fn unreadable_selector_fails_even_with_a_valid_automatic_candidate() {
    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    let unreadable = tree
        .path_to_non_utf8_file("unreadable.toml")
        .expect("the unreadable selector should be created");
    let env = tree.env_with_selector(unreadable.as_str());

    assert_error_contains(
        load_config_with_env(&env, &ConfigLoadOptions::default()),
        "failed to read",
    );
}

#[rstest]
#[case::env_selector(false)]
#[case::config_hint(true)]
fn metadata_error_selector_is_reported(#[case] use_hint: bool) {
    let tree = DiscoveryTree::new(Some("image = \"automatic:v1\"\n"))
        .expect("the temporary discovery tree should be created");
    // A path containing NUL fails metadata lookup with InvalidInput on every
    // supported platform, without depending on permissions or a filesystem.
    let selector = Utf8PathBuf::from("invalid\0selector.toml");

    let result = if use_hint {
        let options = ConfigLoadOptions {
            config_path_hint: Some(selector),
            ..ConfigLoadOptions::default()
        };
        load_config_with_env(&tree.env(), &options)
    } else {
        let env = tree.env_with_selector(selector.as_str());
        load_config_with_env(&env, &ConfigLoadOptions::default())
    };

    assert_error_contains(result, "failed to inspect");
}
