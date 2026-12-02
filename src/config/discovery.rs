//! Configuration-file discovery policy for the loader.
//!
//! The loader builds an `OrthoConfig` [`ConfigDiscovery`] over either the
//! process environment or a snapshot of an injected one. This module owns the
//! inputs that differ between the two: the bounded variable snapshot, the
//! compatibility rule for location variables that are set but empty, and the
//! suppression of the platform's implicit system directory for injected
//! discovery.
//!
//! # Injected isolation
//!
//! `OrthoConfig` adds `/etc/xdg` when `XDG_CONFIG_DIRS` is absent or contains no
//! usable entries. That default is correct for production, where it is the
//! documented system-wide location, but an injected environment must stay
//! closed over the values its caller supplied. Injected discovery therefore
//! drops the implicit system candidates unless the caller names `/etc/xdg`
//! explicitly through `XDG_CONFIG_DIRS` or `XDG_CONFIG_HOME`.
//!
//! # Empty location variables
//!
//! Version 0.12.0 treats a set-but-empty location variable as unset. Version
//! 0.8.0 used the empty value as a base directory, which resolves relative to
//! the process working directory. Production discovery keeps the earlier
//! behaviour so the migration does not change where an existing installation
//! reads its configuration from. Injected discovery keeps the 0.12.0 rule,
//! because an injected source does not own a working directory.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use camino::Utf8PathBuf;
use ortho_config::discovery::ConfigDiscovery;
use ortho_config::{EnvSource, MapEnv, SharedEnvSource, process_env_source};

/// Environment variables consulted during `OrthoConfig` discovery.
///
/// Discovery names filesystem locations through these variables. Snapshotting
/// only this bounded set keeps an injected load closed over the caller's values
/// without copying unrelated variables into the discovery source.
pub(super) const DISCOVERY_ENV_VARS: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_CONFIG_DIRS",
    "APPDATA",
    "LOCALAPPDATA",
    "HOME",
    "USERPROFILE",
];

/// Location variables that v0.8.0 resolved as a working-directory base when
/// set but empty.
///
/// `XDG_CONFIG_DIRS` is deliberately absent: an empty entry list fell back to
/// the platform default in both versions, so it needs no compatibility rule.
const LEGACY_EMPTY_LOCATION_VARS: &[&str] = &[
    "XDG_CONFIG_HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "HOME",
    "USERPROFILE",
];

/// Whether discovery reads the process environment or an injected snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiscoveryIsolation {
    /// Production discovery keeps platform fallbacks and the implicit system
    /// configuration directory.
    Process,
    /// Injected discovery stays closed over the values its caller supplied.
    Injected,
}

/// Build a discovery source closed over an injected environment's values.
///
/// The returned source has no platform home or configuration-directory
/// fallback, so an injected load cannot read the host's locations.
pub(super) fn discovery_env_source<E: mockable::Env>(env: &E) -> SharedEnvSource {
    let values = DISCOVERY_ENV_VARS
        .iter()
        .filter_map(|name| env.string(name).map(|value| (*name, value)))
        .collect::<MapEnv>();
    Arc::new(values)
}

/// Build the production discovery source from the process environment.
///
/// The source keeps the platform fallbacks and restores v0.8.0's treatment of
/// a location variable that is set but empty.
pub(super) fn process_discovery_env_source() -> SharedEnvSource {
    Arc::new(LegacyEmptyLocationEnv::new(process_env_source()))
}

/// Wrap a source so a set-but-empty location variable names the working
/// directory, as v0.8.0 did.
///
/// Production discovery uses this wrapper to preserve the pre-migration
/// candidate list. Injected discovery does not: its values come from a caller,
/// not from a process that owns a meaningful working directory.
#[derive(Debug)]
pub(super) struct LegacyEmptyLocationEnv {
    inner: SharedEnvSource,
}

impl LegacyEmptyLocationEnv {
    /// Wrap `inner`, preserving its fallbacks and working directory.
    pub(super) fn new(inner: SharedEnvSource) -> Self {
        Self { inner }
    }
}

impl EnvSource for LegacyEmptyLocationEnv {
    fn get(&self, key: &str) -> Option<OsString> {
        let value = self.inner.get(key)?;
        let is_legacy_empty = value.is_empty() && LEGACY_EMPTY_LOCATION_VARS.contains(&key);
        if is_legacy_empty {
            return Some(OsString::from("."));
        }
        Some(value)
    }

    fn home_fallback(&self) -> Option<PathBuf> {
        self.inner.home_fallback()
    }

    fn config_dir_fallback(&self) -> Option<PathBuf> {
        self.inner.config_dir_fallback()
    }

    fn current_dir(&self) -> io::Result<PathBuf> {
        self.inner.current_dir()
    }
}

/// Return the discovery candidates for `source`, applying the injected
/// system-directory policy.
pub(super) fn discovery_candidates(
    source: SharedEnvSource,
    isolation: DiscoveryIsolation,
) -> Vec<PathBuf> {
    let explicit_home_candidates = explicit_home_candidates(&source);
    let suppress_system_default =
        isolation == DiscoveryIsolation::Injected && !has_explicit_xdg_dirs(&source);

    let discovery = ConfigDiscovery::builder("podbot")
        .config_file_name("config.toml")
        .dotfile_name(".podbot.toml")
        .env_source(source)
        .build();

    discovery
        .candidates()
        .into_iter()
        .filter(|path| {
            !(suppress_system_default
                && is_implicit_system_candidate(path)
                && !explicit_home_candidates.contains(path))
        })
        .collect()
}

/// Return the candidates derived from an explicitly named `XDG_CONFIG_HOME`.
///
/// Only these two paths belong to the explicit home base. A prefix test would
/// wrongly exempt `/etc/xdg/...` when the caller names `/etc` as the home
/// directory.
fn explicit_home_candidates(source: &SharedEnvSource) -> Vec<PathBuf> {
    let Some(value) = source
        .get("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
    else {
        return Vec::new();
    };
    let config_home = PathBuf::from(value);
    let anchored = if config_home.is_absolute() {
        Some(config_home)
    } else {
        source
            .current_dir()
            .ok()
            .map(|directory| directory.join(config_home))
    };
    anchored.map_or_else(Vec::new, |directory| {
        vec![
            directory.join("podbot").join("config.toml"),
            directory.join(".podbot.toml"),
        ]
    })
}

/// Select the first existing UTF-8 discovery candidate when discovery is
/// enabled.
///
/// For example, disabled discovery yields `None` without probing candidates.
pub(super) fn discover_config_path(
    enabled: bool,
    source: SharedEnvSource,
    isolation: DiscoveryIsolation,
) -> Option<Utf8PathBuf> {
    if !enabled {
        return None;
    }

    discovery_candidates(source, isolation)
        .into_iter()
        .filter(|path| path.exists())
        .find_map(|path| Utf8PathBuf::try_from(path).ok())
}

/// Whether the source names at least one usable `XDG_CONFIG_DIRS` entry.
fn has_explicit_xdg_dirs(source: &SharedEnvSource) -> bool {
    source
        .get("XDG_CONFIG_DIRS")
        .is_some_and(|value| std::env::split_paths(&value).any(|path| !path.as_os_str().is_empty()))
}

/// The two candidates the platform default adds under `/etc/xdg`.
#[cfg(unix)]
const IMPLICIT_SYSTEM_CANDIDATES: &[&str] =
    &["/etc/xdg/podbot/config.toml", "/etc/xdg/.podbot.toml"];

/// Whether `path` is one of the platform's implicit system candidates.
///
/// Only these exact paths come from the default. A supplied `HOME` such as
/// `/etc/xdg/podbot-home` names different paths and must survive.
#[cfg(unix)]
fn is_implicit_system_candidate(path: &Path) -> bool {
    IMPLICIT_SYSTEM_CANDIDATES
        .iter()
        .any(|candidate| path == Path::new(candidate))
}

#[cfg(not(unix))]
fn is_implicit_system_candidate(_path: &Path) -> bool {
    false
}
