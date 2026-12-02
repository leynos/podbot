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
//! or XDG configuration. Injected discovery also drops `OrthoConfig`'s implicit
//! `/etc/xdg` candidates, which it would otherwise add when `XDG_CONFIG_DIRS`
//! is absent or empty. `load_config` keeps the process-backed source, its
//! platform fallbacks, and the implicit system directory.

use camino::Utf8PathBuf;
use cap_std::ambient_authority;
use cap_std::fs_utf8::Dir;
use ortho_config::serde_json;
use ortho_config::{MergeComposer, SharedEnvSource, toml};

use crate::config::discovery::{
    DiscoveryIsolation, discover_config_path, discovery_env_source, process_discovery_env_source,
};
use crate::config::env_vars::collect_env_vars;
use crate::config::{AppConfig, ConfigLoadOptions, ConfigOverrides};
use crate::error::{ConfigError, Result};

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
    load_config_with_source(
        &env,
        process_discovery_env_source(),
        options,
        DiscoveryIsolation::Process,
    )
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
    let discovery_source = discovery_env_source(env);
    load_config_with_source(env, discovery_source, options, DiscoveryIsolation::Injected)
}

/// Load configuration with full layer precedence using an explicit discovery
/// source.
fn load_config_with_source<E: mockable::Env>(
    env: &E,
    discovery_source: SharedEnvSource,
    options: &ConfigLoadOptions,
    isolation: DiscoveryIsolation,
) -> Result<AppConfig> {
    let mut composer = MergeComposer::new();

    // Layer 1: Defaults (serialized from AppConfig::default()).
    let defaults =
        serde_json::to_value(AppConfig::default()).map_err(|e| ConfigError::ParseError {
            message: format!("failed to serialize defaults: {e}"),
        })?;
    composer.push_defaults(defaults);

    // Layer 2: Configuration file.
    let config_path = resolve_config_path(env, options, discovery_source, isolation);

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
    discovery_source: SharedEnvSource,
    isolation: DiscoveryIsolation,
) -> Option<Utf8PathBuf> {
    match options.config_path_hint.as_ref() {
        Some(hint) if hint.exists() => Some(hint.clone()),
        Some(_) => discover_config_path(options.discover_config, discovery_source, isolation),
        None => env_path(env)
            .or_else(|| discover_config_path(options.discover_config, discovery_source, isolation)),
    }
}

/// Use `PODBOT_CONFIG_PATH` only when its injected value names an existing path.
/// For example, `PODBOT_CONFIG_PATH` naming a missing file yields `None`.
fn env_path<E: mockable::Env>(env: &E) -> Option<Utf8PathBuf> {
    env.string("PODBOT_CONFIG_PATH").and_then(|raw| {
        let path = Utf8PathBuf::from(raw);
        path.exists().then_some(path)
    })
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

#[cfg(test)]
mod tests {
    //! Unit tests for discovery environment snapshotting.

    use super::discovery_env_source;

    /// The snapshot exposes only the discovery inputs and no host fallbacks.
    #[test]
    fn discovery_env_source_is_closed_over_named_inputs() {
        let mut env = mockable::MockEnv::new();
        env.expect_string().returning(|key| match key {
            "HOME" => Some(String::from("/fake/home")),
            "XDG_CONFIG_HOME" => Some(String::from("/fake/xdg")),
            "UNRELATED_SECRET" => Some(String::from("secret")),
            _ => None,
        });

        let source = discovery_env_source(&env);

        assert_eq!(
            source.get("HOME").as_deref(),
            Some(std::ffi::OsStr::new("/fake/home"))
        );
        assert_eq!(
            source.get("XDG_CONFIG_HOME").as_deref(),
            Some(std::ffi::OsStr::new("/fake/xdg"))
        );
        assert!(source.get("UNRELATED_SECRET").is_none());
        assert!(source.home_fallback().is_none());
        assert!(source.config_dir_fallback().is_none());
    }
}
