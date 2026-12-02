//! Unit tests for the injected discovery environment snapshot.

use mockable::MockEnv;
use ortho_config::EnvSource;

use crate::config::loader::DISCOVERY_ENV_VARS;
use crate::config::loader::discovery_env;

use std::collections::HashMap;
use std::ffi::OsStr;
#[cfg(any(unix, target_os = "redox"))]
use std::sync::Arc;
#[cfg(any(unix, target_os = "redox"))]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(any(unix, target_os = "redox"))]
use crate::config::loader::INJECTED_XDG_CONFIG_DIRS_SENTINEL;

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
fn snapshot_forwards_every_discovery_variable() {
    let values = [
        ("XDG_CONFIG_HOME", "/xdg-home"),
        ("XDG_CONFIG_DIRS", "/xdg-dirs"),
        ("APPDATA", "/appdata"),
        ("LOCALAPPDATA", "/localappdata"),
        ("HOME", "/home"),
        ("USERPROFILE", "/userprofile"),
    ];
    let expected: HashMap<&str, &str> = values.into_iter().collect();
    let source = discovery_env(&env_with(&values));

    for &name in DISCOVERY_ENV_VARS {
        let value = expected
            .get(name)
            .expect("every discovery variable must have a test value");
        assert_eq!(
            source.get(name).as_deref(),
            Some(OsStr::new(value)),
            "the snapshot must forward {name}"
        );
    }
}

#[cfg(any(unix, target_os = "redox"))]
#[test]
fn absent_system_dirs_use_the_non_directory_sentinel() {
    let source = discovery_env(&env_with(&[]));

    assert_eq!(
        source.get("XDG_CONFIG_DIRS").as_deref(),
        Some(OsStr::new(INJECTED_XDG_CONFIG_DIRS_SENTINEL))
    );
}

#[cfg(any(unix, target_os = "redox"))]
#[test]
fn explicit_system_dirs_are_preserved() {
    let source = discovery_env(&env_with(&[("XDG_CONFIG_DIRS", "/opt/acme:/etc/acme")]));

    assert_eq!(
        source.get("XDG_CONFIG_DIRS").as_deref(),
        Some(OsStr::new("/opt/acme:/etc/acme"))
    );
}

#[cfg(any(unix, target_os = "redox"))]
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

#[cfg(any(unix, target_os = "redox"))]
mod property_tests {
    //! Property coverage for the Unix sentinel invariant.

    use std::ffi::OsString;

    use ortho_config::EnvSource;
    use proptest::prelude::*;

    use super::{discovery_env, env_with};
    use crate::config::loader::INJECTED_XDG_CONFIG_DIRS_SENTINEL;

    proptest! {
        #[test]
        fn snapshot_always_carries_a_system_list(xdg_value in proptest::option::of(any::<String>())) {
            let env = xdg_value.as_deref().map_or_else(
                || env_with(&[]),
                |list| env_with(&[("XDG_CONFIG_DIRS", list)]),
            );
            let source = discovery_env(&env);
            let captured = source.get("XDG_CONFIG_DIRS");

            prop_assert!(
                captured.is_some(),
                "the snapshot must always carry XDG_CONFIG_DIRS"
            );
            let usable = xdg_value.as_deref().is_some_and(|list| {
                std::env::split_paths(std::ffi::OsStr::new(list))
                    .any(|path| !path.as_os_str().is_empty())
            });
            let expected = if usable {
                OsString::from(xdg_value.as_deref().map_or("", |list| list))
            } else {
                OsString::from(INJECTED_XDG_CONFIG_DIRS_SENTINEL)
            };
            prop_assert_eq!(captured, Some(expected));
        }
    }
}

#[cfg(windows)]
#[test]
fn absent_system_dirs_stay_absent_on_windows() {
    let source = discovery_env(&env_with(&[]));

    assert!(
        source.get("XDG_CONFIG_DIRS").is_none(),
        "Windows has no /etc/xdg default, so no sentinel is inserted"
    );
}
