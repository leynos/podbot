//! Snapshotting injected environments for configuration discovery.
//!
//! Discovery in `OrthoConfig` reads filesystem locations from a set of
//! environment variables and, on Unix, falls back to host-wide defaults when
//! those variables are absent. An injected load must instead be closed over
//! the caller's values, so this module copies the relevant variables into a
//! source with no platform fallback and guards the one implicit default that
//! would otherwise leak the host's configuration.

#[cfg(any(unix, target_os = "redox"))]
use std::ffi::OsStr;

#[cfg(any(unix, target_os = "redox"))]
use ortho_config::EnvSource;
use ortho_config::MapEnv;

/// Environment variables that `OrthoConfig`'s discovery consults.
///
/// Discovery names filesystem locations through these variables. Snapshotting
/// only this bounded set keeps an injected load closed over the caller's
/// values without copying unrelated variables into the discovery source.
pub(crate) const DISCOVERY_ENV_VARS: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_CONFIG_DIRS",
    "APPDATA",
    "LOCALAPPDATA",
    "HOME",
    "USERPROFILE",
];

/// A Unix path that cannot name a directory, used to suppress the implicit
/// `/etc/xdg` fallback for an injected environment with no usable system list.
#[cfg(any(unix, target_os = "redox"))]
pub(crate) const INJECTED_XDG_CONFIG_DIRS_SENTINEL: &str =
    "/dev/null/ortho-config-injected-xdg-config-dirs";

/// Snapshot an injected environment's discovery inputs into a closed source.
///
/// The returned source has no platform home or configuration-directory
/// fallback, so an injected load cannot read the host's locations. On Unix,
/// `OrthoConfig` otherwise falls back to `/etc/xdg` when `XDG_CONFIG_DIRS` is
/// absent or empty; that implicit host-wide list is replaced with a path that
/// cannot name a directory. Windows has no such default, so no sentinel is
/// added there. Explicit non-empty lists, including caller-supplied system
/// directories, are preserved. For example, an empty environment yields a
/// source whose only candidates come from the process working directory.
pub(crate) fn discovery_env<E: mockable::Env>(env: &E) -> MapEnv {
    let source: MapEnv = DISCOVERY_ENV_VARS
        .iter()
        .filter_map(|name| env.string(name).map(|value| (*name, value)))
        .collect();

    #[cfg(any(unix, target_os = "redox"))]
    {
        add_unix_system_guard(source)
    }
    #[cfg(not(any(unix, target_os = "redox")))]
    {
        source
    }
}

/// Suppress the implicit `/etc/xdg` fallback for an injected environment.
///
/// Decides from the value already captured in the snapshot, never from a
/// second read: an environment that changed between reads could otherwise
/// leave neither a list nor the sentinel, reopening the host-wide fallback.
#[cfg(any(unix, target_os = "redox"))]
fn add_unix_system_guard(mut source: MapEnv) -> MapEnv {
    let captured_dirs = source.get("XDG_CONFIG_DIRS");
    if !has_usable_xdg_config_dirs(captured_dirs.as_deref()) {
        source.insert("XDG_CONFIG_DIRS", INJECTED_XDG_CONFIG_DIRS_SENTINEL);
    }
    source
}

/// Returns whether the captured list names at least one usable entry.
///
/// The check mirrors `OrthoConfig`'s split-and-filter rule, so an empty value
/// or a value such as `":"` counts as no usable list.
#[cfg(any(unix, target_os = "redox"))]
fn has_usable_xdg_config_dirs(list: Option<&OsStr>) -> bool {
    list.is_some_and(|value| std::env::split_paths(value).any(|path| !path.as_os_str().is_empty()))
}
