//! Configuration loading with layered precedence.
//!
//! This module provides functions to load configuration with the precedence order
//! (lowest to highest): application defaults, configuration file, environment
//! variables, host overrides.
//!
//! # Architecture Note: Why Manual Layer Composition?
//!
//! The `OrthoConfig` derive macro provides `load()` and `compose_layers()` methods
//! that handle discovery, environment variables, and CLI parsing automatically.
//! However, this loader uses `MergeComposer` manually because:
//!
//! 1. **Subcommand separation**: The CLI (`Cli` struct) handles subcommand dispatch
//!    via clap's `#[command(subcommand)]`, while `AppConfig` holds configuration
//!    values. `OrthoConfig`'s `load()` expects to own the entire CLI parsing.
//!
//! 2. **Environment variable validation**: `OrthoConfig`'s environment layer uses
//!    Figment, which silently ignores unparsable values. This loader implements
//!    fail-fast validation that returns errors for invalid typed values.
//!
//! 3. **Custom discovery integration**: Hosts (including the `podbot` CLI) can
//!    provide an explicit config-path hint, which must be honoured before falling
//!    back to discovery candidates.
//!
//! The trade-off is more code in this module, but better error messages and
//! integration with the existing CLI structure.
//!
//! # Environment Variable Handling
//!
//! Environment variables with unparsable values (e.g., `PODBOT_SANDBOX_PRIVILEGED=maybe`
//! instead of `true`/`false`) return an error immediately. This fail-fast approach
//! ensures misconfigurations are visible to users rather than silently falling back
//! to defaults.
//!
//! String fields (e.g., `PODBOT_ENGINE_SOCKET`) are always accepted. Typed fields
//! like booleans (`PODBOT_SANDBOX_PRIVILEGED`) or integers (`PODBOT_GITHUB_APP_ID`)
//! must have valid values or the configuration loading will fail with a clear error.
//!
//! # Discovery Environment
//!
//! `load_config_with_env` also supplies the injected environment to file
//! discovery. Discovery reads only the variables that name filesystem
//! locations (`XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `APPDATA`, `LOCALAPPDATA`,
//! `HOME`, and `USERPROFILE`), and a source built from an injected environment
//! has no platform fallback, so a fake environment cannot read the host's home
//! or XDG configuration. The implicit `/etc/xdg` system list is suppressed when
//! the injected environment names no usable `XDG_CONFIG_DIRS`; explicitly
//! supplied system directories still contribute. `load_config` keeps the
//! process-backed source and its platform fallbacks.

use std::ffi::OsStr;
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use cap_std::ambient_authority;
use cap_std::fs_utf8::Dir;
use ortho_config::discovery::ConfigDiscovery;
use ortho_config::serde_json;
use ortho_config::{EnvSource, MapEnv, MergeComposer, SharedEnvSource, toml};

use crate::config::env_vars::collect_env_vars;
use crate::config::{AppConfig, ConfigLoadOptions, ConfigOverrides};
use crate::error::{ConfigError, Result};

/// Environment variables that `OrthoConfig`'s discovery consults.
///
/// Discovery names filesystem locations through these variables. Snapshotting
/// only this bounded set keeps an injected load closed over the caller's
/// values without copying unrelated variables into the discovery source.
const DISCOVERY_ENV_VARS: &[&str] = &[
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
    let mut source: MapEnv = DISCOVERY_ENV_VARS
        .iter()
        .filter_map(|name| env.string(name).map(|value| (*name, value)))
        .collect();

    #[cfg(any(unix, target_os = "redox"))]
    {
        // Decide from the value already captured in the snapshot, never from a
        // second read: an environment that changed between reads could
        // otherwise leave neither a list nor the sentinel, reopening the
        // `/etc/xdg` fallback.
        let captured_dirs = source.get("XDG_CONFIG_DIRS");
        if !has_usable_xdg_config_dirs(captured_dirs.as_deref()) {
            source.insert("XDG_CONFIG_DIRS", INJECTED_XDG_CONFIG_DIRS_SENTINEL);
        }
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

/// Load a configuration file and push it to the composer.
///
/// Uses `cap_std::fs_utf8` for capability-oriented filesystem access as per
/// project conventions. The function opens the parent directory of the config
/// file and reads from there.
fn load_config_file(path: &Utf8PathBuf, composer: &mut MergeComposer) -> Result<()> {
    // Open the parent directory using ambient authority, then read the file.
    let current_dir = Utf8PathBuf::from(".");
    let parent = path.parent().unwrap_or_else(|| current_dir.as_ref());
    let file_name = path.file_name().unwrap_or(path.as_str());

    let dir = Dir::open_ambient_dir(parent, ambient_authority()).map_err(|e| {
        ConfigError::ParseError {
            message: format!("failed to open directory {parent}: {e}"),
        }
    })?;

    let content = dir
        .read_to_string(file_name)
        .map_err(|e| ConfigError::ParseError {
            message: format!("failed to read {path}: {e}"),
        })?;

    let value =
        toml::from_str::<serde_json::Value>(&content).map_err(|e| ConfigError::ParseError {
            message: format!("failed to parse {path}: {e}"),
        })?;

    composer.push_file(value, Some(path.clone()));
    Ok(())
}

/// Load configuration with full layer precedence from the process environment.
///
/// This function loads configuration from all available sources:
/// 1. Application defaults defined in the struct
/// 2. Configuration file (discovered via XDG paths or `PODBOT_CONFIG_PATH`)
/// 3. Environment variables prefixed with `PODBOT_`
/// 4. Host-supplied overrides (for example CLI flags)
///
/// Later sources override earlier ones. After merging, the configuration is
/// semantically validated via `AppConfig::normalize_and_validate`.
///
/// File discovery uses the process-backed environment source, including its
/// platform home and configuration-directory fallbacks.
///
/// # Errors
///
/// Returns `ConfigError` if configuration loading fails due to:
/// - Malformed configuration files
/// - Invalid typed environment variable values (e.g., non-boolean for
///   `PODBOT_SANDBOX_PRIVILEGED`)
/// - Missing required fields after merge
/// - Semantic validation failures (`ConfigError::InvalidValue`) such as illegal
///   `(command_intent, agent.mode)` combinations or missing host mount paths
pub fn load_config(options: &ConfigLoadOptions) -> Result<AppConfig> {
    let env = mockable::DefaultEnv;
    load_config_with_discovery_source(&env, options, None)
}

/// Load configuration with full layer precedence using an injected environment.
///
/// This function enables deterministic unit and behavioural testing without
/// mutating the process environment. Both the `PODBOT_*` value layer and file
/// discovery read the supplied environment; discovery is closed over the named
/// inputs and never falls back to the host's home or XDG locations. After
/// merging, the configuration is semantically validated via
/// `AppConfig::normalize_and_validate`.
///
/// # Errors
///
/// Returns `ConfigError` if configuration loading fails due to:
/// - Malformed configuration files
/// - Invalid typed environment variable values (e.g., non-boolean for
///   `PODBOT_SANDBOX_PRIVILEGED`)
/// - `OrthoConfig` merge failures after layer composition
/// - Semantic validation failures (`ConfigError::InvalidValue`) such as illegal
///   `(command_intent, agent.mode)` combinations or missing host mount paths
pub fn load_config_with_env<E: mockable::Env>(
    env: &E,
    options: &ConfigLoadOptions,
) -> Result<AppConfig> {
    let discovery_source: SharedEnvSource = Arc::new(discovery_env(env));
    load_config_with_discovery_source(env, options, Some(discovery_source))
}

/// Load configuration with an explicit discovery source.
///
/// `None` keeps the process-backed discovery source and its platform
/// fallbacks; `Some` confines discovery to the supplied source.
fn load_config_with_discovery_source<E: mockable::Env>(
    env: &E,
    options: &ConfigLoadOptions,
    discovery_source: Option<SharedEnvSource>,
) -> Result<AppConfig> {
    let mut composer = MergeComposer::new();

    // Layer 1: Defaults (serialized from AppConfig::default()).
    let defaults =
        serde_json::to_value(AppConfig::default()).map_err(|e| ConfigError::ParseError {
            message: format!("failed to serialize defaults: {e}"),
        })?;
    composer.push_defaults(defaults);

    // Layer 2: Configuration file.
    let config_path = resolve_config_path(env, options, discovery_source)?;

    if let Some(ref path) = config_path {
        load_config_file(path, &mut composer)?;
    }

    // Layer 3: Environment variables.
    let env_values = collect_env_vars(env)?;
    if !env_values.is_null() {
        composer.push_environment(env_values);
    }

    // Layer 4: host overrides.
    let overrides = build_overrides(&options.overrides)?;
    if !overrides.is_null() {
        composer.push_cli(overrides);
    }

    // Merge all layers into the final configuration.
    let merged_config =
        AppConfig::merge_from_layers(composer.layers()).map_err(ConfigError::OrthoConfig)?;
    let mut config = merged_config;
    config.normalize_and_validate(options.command_intent)?;

    Ok(config)
}

/// Choose an existing hint before discovery; without a hint, try the environment.
/// For example, an existing explicit hint wins over `PODBOT_CONFIG_PATH`.
fn resolve_config_path<E: mockable::Env>(
    env: &E,
    options: &ConfigLoadOptions,
    discovery_source: Option<SharedEnvSource>,
) -> Result<Option<Utf8PathBuf>> {
    let Some(hint) = options.config_path_hint.as_ref() else {
        if let Some(path) = env_path(env)? {
            return Ok(Some(path));
        }
        return Ok(discover_config_path(
            options.discover_config,
            discovery_source,
        ));
    };

    if path_exists(hint)? {
        return Ok(Some(hint.clone()));
    }

    Ok(discover_config_path(
        options.discover_config,
        discovery_source,
    ))
}

/// Use `PODBOT_CONFIG_PATH` only when its injected value names an existing path.
/// For example, `PODBOT_CONFIG_PATH` naming a missing file yields `None`.
fn env_path<E: mockable::Env>(env: &E) -> Result<Option<Utf8PathBuf>> {
    let Some(raw) = env.string("PODBOT_CONFIG_PATH") else {
        return Ok(None);
    };
    let path = Utf8PathBuf::from(raw);
    Ok(path_exists(&path)?.then_some(path))
}

/// Check a selected path without treating a metadata failure as absence.
///
/// `Path::exists()` collapses every metadata error to `false`, so a selected
/// path whose parent cannot be searched would silently fall through to
/// discovery. For example, a parent directory denying access returns
/// `ConfigError::ParseError` rather than `false`.
fn path_exists(path: &Utf8Path) -> Result<bool> {
    path.as_std_path().try_exists().map_err(|error| {
        ConfigError::ParseError {
            message: format!("failed to inspect configuration path {path}: {error}"),
        }
        .into()
    })
}

/// Select the first existing UTF-8 discovery candidate when discovery is enabled.
///
/// `env_source` confines discovery to an injected environment; `None` keeps the
/// process-backed source and its platform fallbacks. For example, disabled
/// discovery yields `None` without probing candidates.
fn discover_config_path(enabled: bool, env_source: Option<SharedEnvSource>) -> Option<Utf8PathBuf> {
    if !enabled {
        return None;
    }

    let builder = ConfigDiscovery::builder("podbot")
        .config_file_name("config.toml")
        .dotfile_name(".podbot.toml");
    let configured = match env_source {
        Some(source) => builder.env_source(source),
        None => builder,
    };

    configured
        .build()
        .candidates()
        .into_iter()
        .filter(|path| path.exists())
        .find_map(|path| Utf8PathBuf::try_from(path).ok())
}

/// Build a JSON value containing host overrides.
fn build_overrides(overrides: &ConfigOverrides) -> Result<serde_json::Value> {
    if overrides.is_empty() {
        return Ok(serde_json::Value::Null);
    }

    let mut json_overrides = serde_json::Map::new();

    if let Some(ref socket) = overrides.engine_socket {
        json_overrides.insert(
            "engine_socket".to_owned(),
            serde_json::Value::String(socket.clone()),
        );
    }

    if let Some(ref image) = overrides.image {
        json_overrides.insert("image".to_owned(), serde_json::Value::String(image.clone()));
    }

    if let Some(agent) = build_agent_overrides(overrides)? {
        json_overrides.insert("agent".to_owned(), serde_json::Value::Object(agent));
    }

    Ok(serde_json::Value::Object(json_overrides))
}

/// Build the nested agent override object, if any agent override is set.
fn build_agent_overrides(
    overrides: &ConfigOverrides,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>> {
    if overrides.agent_kind.is_none() && overrides.agent_mode.is_none() {
        return Ok(None);
    }

    let mut agent = serde_json::Map::new();

    if let Some(kind) = overrides.agent_kind {
        agent.insert("kind".to_owned(), serialize_agent_override("kind", kind)?);
    }

    if let Some(mode) = overrides.agent_mode {
        agent.insert("mode".to_owned(), serialize_agent_override("mode", mode)?);
    }

    Ok(Some(agent))
}

/// Serialize a single agent override field, labelling failures by field name.
fn serialize_agent_override<T: serde::Serialize>(
    field: &str,
    value: T,
) -> Result<serde_json::Value> {
    serde_json::to_value(value).map_err(|error| {
        ConfigError::ParseError {
            message: format!("failed to serialize agent {field} override: {error}"),
        }
        .into()
    })
}
