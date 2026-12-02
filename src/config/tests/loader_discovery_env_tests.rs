//! Unit tests for the injected discovery environment snapshot.

use std::ffi::OsStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

#[test]
fn changing_reads_cannot_reopen_the_system_fallback() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_env = Arc::clone(&calls);
    let mut env = MockEnv::new();
    env.expect_string().returning(move |key| {
        if key == "XDG_CONFIG_DIRS" {
            let call = calls_for_env.fetch_add(1, Ordering::SeqCst);
            // Absent on the first read, present on any later read.
            return (call != 0).then(|| String::from("/opt/acme"));
        }
        None
    });

    let source = discovery_env(&env);

    assert_eq!(
        source.get("XDG_CONFIG_DIRS").as_deref(),
        Some(OsStr::new(INJECTED_XDG_CONFIG_DIRS_SENTINEL)),
        "the snapshot must decide from its captured value"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "discovery must read XDG_CONFIG_DIRS exactly once"
    );
}
