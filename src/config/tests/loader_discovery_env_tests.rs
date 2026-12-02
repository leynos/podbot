//! Unit tests for the injected discovery environment snapshot.

use std::ffi::OsStr;

use mockable::MockEnv;
use ortho_config::EnvSource;

use crate::config::loader::{INJECTED_XDG_CONFIG_DIRS_SENTINEL, discovery_env};

/// Build a mock environment that returns only the supplied pairs.
fn env_with(values: &[(&str, &str)]) -> MockEnv {
    let mapped: std::collections::HashMap<String, String> = values
        .iter()
        .map(|(key, value)| (String::from(*key), String::from(*value)))
        .collect();
    let mut env = MockEnv::new();
    env.expect_string()
        .returning(move |key| mapped.get(key).cloned());
    env
}

#[test]
fn absent_system_dirs_use_the_non_directory_sentinel() {
    let source = discovery_env(&env_with(&[]));

    assert_eq!(
        source.get("XDG_CONFIG_DIRS").as_deref(),
        Some(OsStr::new(INJECTED_XDG_CONFIG_DIRS_SENTINEL))
    );
}

#[test]
fn explicit_system_dirs_are_preserved() {
    let source = discovery_env(&env_with(&[("XDG_CONFIG_DIRS", "/opt/acme:/etc/acme")]));

    assert_eq!(
        source.get("XDG_CONFIG_DIRS").as_deref(),
        Some(OsStr::new("/opt/acme:/etc/acme"))
    );
}
