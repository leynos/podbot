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

/// Whether `candidate` is `relative` beneath the working directory.
fn is_working_dir_candidate(candidate: &Path, relative: &str) -> bool {
    candidate.starts_with(working_dir()) && candidate.ends_with(relative)
}

/// Whether any candidate is `relative` beneath the working directory.
fn has_working_dir_candidate(candidates: &[PathBuf], relative: &str) -> bool {
    candidates
        .iter()
        .any(|candidate| is_working_dir_candidate(candidate, relative))
}

/// Injected discovery drops the implicit `/etc/xdg` default.
#[cfg(unix)]
#[test]
fn injected_discovery_suppresses_implicit_system_config() {
    let candidates = discovery_candidates(
        source(&[("HOME", "/nonexistent-podbot-home")]),
        DiscoveryIsolation::Injected,
    );

    assert!(
        !candidates
            .iter()
            .any(|candidate| candidate.starts_with("/etc/xdg")),
        "injected discovery must not probe the host system directory: {candidates:?}"
    );
}

/// Injected discovery drops the implicit default for unusable directory lists.
#[cfg(unix)]
#[rstest]
#[case::empty("")]
#[case::separators_only(":")]
fn injected_discovery_suppresses_unusable_system_config_dirs(#[case] dirs: &str) {
    let candidates = discovery_candidates(
        source(&[
            ("HOME", "/nonexistent-podbot-home"),
            ("XDG_CONFIG_DIRS", dirs),
        ]),
        DiscoveryIsolation::Injected,
    );

    assert!(
        !candidates
            .iter()
            .any(|candidate| candidate.starts_with("/etc/xdg")),
        "an unusable XDG_CONFIG_DIRS must not expose the host system \
         directory: {candidates:?}"
    );
}

/// Injected discovery keeps `/etc/xdg` when the caller names it explicitly.
#[cfg(unix)]
#[test]
fn injected_discovery_keeps_explicit_system_config_dir() {
    let candidates = discovery_candidates(
        source(&[
            ("HOME", "/nonexistent-podbot-home"),
            ("XDG_CONFIG_DIRS", "/etc/xdg"),
        ]),
        DiscoveryIsolation::Injected,
    );

    assert!(
        candidates
            .iter()
            .any(|candidate| candidate == Path::new("/etc/xdg/podbot/config.toml")),
        "explicit system directories must survive injection: {candidates:?}"
    );
}

/// Production discovery keeps the platform's implicit system directory.
#[cfg(unix)]
#[test]
fn production_discovery_keeps_implicit_system_config() {
    let candidates = discovery_candidates(
        legacy(source(&[("HOME", "/nonexistent-podbot-home")])),
        DiscoveryIsolation::Process,
    );

    assert!(
        candidates
            .iter()
            .any(|candidate| candidate == Path::new("/etc/xdg/podbot/config.toml")),
        "production discovery must probe the system directory: {candidates:?}"
    );
}

/// An empty `XDG_CONFIG_HOME` keeps v0.8.0's working-directory base.
#[cfg(unix)]
#[test]
fn production_discovery_treats_empty_xdg_home_as_working_directory() {
    let candidates = discovery_candidates(
        legacy(source(&[("XDG_CONFIG_HOME", "")])),
        DiscoveryIsolation::Process,
    );

    assert!(
        has_working_dir_candidate(&candidates, "podbot/config.toml"),
        "an empty XDG_CONFIG_HOME must keep its relative base: {candidates:?}"
    );
}

/// An empty `HOME` keeps v0.8.0's working-directory `.config` base.
#[cfg(unix)]
#[test]
fn production_discovery_treats_empty_home_as_working_directory() {
    let candidates =
        discovery_candidates(legacy(source(&[("HOME", "")])), DiscoveryIsolation::Process);

    assert!(
        has_working_dir_candidate(&candidates, ".config/podbot/config.toml"),
        "an empty HOME must keep its relative .config base: {candidates:?}"
    );
}

/// An empty `APPDATA` keeps v0.8.0's working-directory base.
#[cfg(unix)]
#[test]
fn production_discovery_treats_empty_appdata_as_working_directory() {
    let candidates = discovery_candidates(
        legacy(source(&[
            ("XDG_CONFIG_HOME", "/nonexistent-podbot-xdg"),
            ("APPDATA", ""),
        ])),
        DiscoveryIsolation::Process,
    );

    assert!(
        has_working_dir_candidate(&candidates, "podbot/config.toml"),
        "an empty APPDATA must keep its relative base: {candidates:?}"
    );
}

/// Empty `LOCALAPPDATA` and `USERPROFILE` keep v0.8.0's relative bases.
#[cfg(unix)]
#[rstest]
#[case::local_appdata("LOCALAPPDATA", "podbot/config.toml")]
#[case::user_profile("USERPROFILE", ".config/podbot/config.toml")]
fn production_discovery_treats_other_empty_locations_as_working_directory(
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
