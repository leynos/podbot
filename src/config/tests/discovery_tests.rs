//! Unit tests for configuration-file discovery policy.
//!
//! These tests pin the two behaviours that must differ between production and
//! injected discovery: the platform's implicit system directory and the
//! treatment of location variables that are set but empty.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ortho_config::{MapEnv, SharedEnvSource};
use rstest::rstest;

use crate::config::discovery::{DiscoveryIsolation, LegacyEmptyLocationEnv, discovery_candidates};

/// Build a discovery source from explicit values.
fn source(values: &[(&str, &str)]) -> SharedEnvSource {
    let env = values.iter().fold(MapEnv::new(), |env, (key, value)| {
        env.with_var(*key, *value)
    });
    Arc::new(env)
}

/// Apply the legacy empty-location wrapper used by production discovery.
fn legacy(source: SharedEnvSource) -> SharedEnvSource {
    Arc::new(LegacyEmptyLocationEnv::new(source))
}

/// Return the current working directory.
fn working_dir() -> PathBuf {
    std::env::current_dir().expect("working directory should resolve")
}

/// Whether any candidate is `relative` beneath the working directory.
fn has_working_dir_candidate(candidates: &[PathBuf], relative: &str) -> bool {
    candidates
        .iter()
        .any(|candidate| candidate.starts_with(working_dir()) && candidate.ends_with(relative))
}

/// Whether the implicit system candidate is present.
fn has_implicit_system_candidate(candidates: &[PathBuf]) -> bool {
    candidates
        .iter()
        .any(|candidate| candidate == Path::new("/etc/xdg/podbot/config.toml"))
}

/// The platform system directory follows the isolation mode.
#[cfg(unix)]
#[rstest]
#[case::injected_absent(DiscoveryIsolation::Injected, None, false)]
#[case::injected_empty(DiscoveryIsolation::Injected, Some(""), false)]
#[case::injected_separators(DiscoveryIsolation::Injected, Some(":"), false)]
#[case::injected_explicit(DiscoveryIsolation::Injected, Some("/etc/xdg"), true)]
#[case::process_absent(DiscoveryIsolation::Process, None, true)]
fn system_directory_policy(
    #[case] isolation: DiscoveryIsolation,
    #[case] xdg_dirs: Option<&str>,
    #[case] expect_system: bool,
) {
    let mut values = vec![("HOME", "/nonexistent-podbot-home")];
    if let Some(dirs) = xdg_dirs {
        values.push(("XDG_CONFIG_DIRS", dirs));
    }
    let base = source(&values);
    let discovery_source = if isolation == DiscoveryIsolation::Process {
        legacy(base)
    } else {
        base
    };

    let candidates = discovery_candidates(discovery_source, isolation);

    assert_eq!(
        has_implicit_system_candidate(&candidates),
        expect_system,
        "unexpected system-directory decision: {candidates:?}"
    );
}

/// Empty location variables keep v0.8.0's working-directory bases in
/// production.
#[cfg(unix)]
#[rstest]
#[case::xdg_home("XDG_CONFIG_HOME", "podbot/config.toml")]
#[case::home("HOME", ".config/podbot/config.toml")]
#[case::appdata("APPDATA", "podbot/config.toml")]
#[case::local_appdata("LOCALAPPDATA", "podbot/config.toml")]
#[case::user_profile("USERPROFILE", ".config/podbot/config.toml")]
fn production_discovery_treats_empty_location_as_working_directory(
    #[case] variable: &str,
    #[case] relative: &str,
) {
    let candidates = discovery_candidates(
        legacy(source(&[
            ("XDG_CONFIG_HOME", "/nonexistent-podbot-xdg"),
            (variable, ""),
        ])),
        DiscoveryIsolation::Process,
    );

    assert!(
        has_working_dir_candidate(&candidates, relative),
        "an empty {variable} must keep its relative base: {candidates:?}"
    );
}

/// Injected discovery keeps v0.12.0's empty-as-unset rule.
#[cfg(unix)]
#[test]
fn injected_discovery_ignores_empty_location_variables() {
    let candidates = discovery_candidates(
        source(&[("XDG_CONFIG_HOME", ""), ("HOME", ""), ("APPDATA", "")]),
        DiscoveryIsolation::Injected,
    );

    assert!(
        !candidates
            .iter()
            .any(|candidate| candidate.ends_with("podbot/config.toml")),
        "an injected empty location must not become a working-directory base: \
         {candidates:?}"
    );
}

/// A supplied home beneath `/etc/xdg` keeps its own candidates.
#[cfg(unix)]
#[test]
fn injected_discovery_keeps_supplied_home_under_system_prefix() {
    let candidates = discovery_candidates(
        source(&[("HOME", "/etc/xdg/podbot-home")]),
        DiscoveryIsolation::Injected,
    );

    assert!(
        !has_implicit_system_candidate(&candidates),
        "the implicit system candidates must still be dropped: {candidates:?}"
    );
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate
                == Path::new("/etc/xdg/podbot-home/.config/podbot/config.toml")),
        "a supplied home beneath /etc/xdg must survive: {candidates:?}"
    );
}

/// An explicit `/etc` home keeps only its own candidates, not `/etc/xdg`.
#[cfg(unix)]
#[test]
fn injected_discovery_does_not_exempt_implicit_system_under_a_home_prefix() {
    let candidates = discovery_candidates(
        source(&[("XDG_CONFIG_HOME", "/etc")]),
        DiscoveryIsolation::Injected,
    );

    assert!(
        !has_implicit_system_candidate(&candidates),
        "an explicit /etc home must not re-admit the implicit system directory: \
         {candidates:?}"
    );
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate == Path::new("/etc/podbot/config.toml")),
        "the explicit home candidates must survive: {candidates:?}"
    );
}
