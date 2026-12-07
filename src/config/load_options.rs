//! Library-facing configuration load options.
//!
//! This module defines the configuration-loading inputs that embedders pass to
//! the podbot library. The types here intentionally avoid depending on Clap or
//! any CLI parse structures so host applications can configure podbot without
//! going through command-line parsing.

use camino::Utf8PathBuf;
use ortho_config::serde_json::{Map, Value};

use crate::config::{AgentKind, AgentMode, CommandIntent};

/// High-precedence configuration overrides supplied by the host application.
///
/// These overrides are applied after configuration files and environment
/// variables, matching the precedence of CLI flags in the `podbot` binary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigOverrides {
    /// Container engine socket path or URL.
    pub engine_socket: Option<String>,

    /// Sandbox container image reference.
    pub image: Option<String>,

    /// Agent kind override supplied by the host adapter.
    pub agent_kind: Option<AgentKind>,

    /// Agent mode override supplied by the host adapter.
    pub agent_mode: Option<AgentMode>,
}

impl ConfigOverrides {
    /// Returns whether no overrides are present.
    ///
    /// The exhaustive destructure mirrors the conversion mapping, so adding a
    /// field forces both places to be updated together.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        let Self {
            engine_socket,
            image,
            agent_kind,
            agent_mode,
        } = self;

        engine_socket.is_none() && image.is_none() && agent_kind.is_none() && agent_mode.is_none()
    }
}

/// Converts borrowed host overrides into a sparse JSON configuration layer.
///
/// Only fields that carry a value are emitted: absent fields are omitted rather
/// than represented as `null`, so they cannot mask values from lower-precedence
/// layers. An override set that produces no mapped keys converts to
/// [`Value::Null`], which lets the loader skip pushing the layer entirely.
///
/// `agent` is emitted as a nested object containing whichever of `agent.kind`
/// and `agent.mode` are set, and is omitted when neither is present. Values are
/// copied verbatim, including whitespace.
///
/// The exhaustive destructure below means that adding a field to
/// [`ConfigOverrides`] fails compilation until the new field is mapped here.
/// Emptiness is derived from the assembled layer rather than from a separate
/// field list, so the null guard cannot drift from the mapping.
impl From<&ConfigOverrides> for Value {
    fn from(overrides: &ConfigOverrides) -> Self {
        let ConfigOverrides {
            engine_socket,
            image,
            agent_kind,
            agent_mode,
        } = overrides;

        let mut layer = Map::new();

        if let Some(socket) = engine_socket {
            layer.insert("engine_socket".to_owned(), Self::String(socket.clone()));
        }

        if let Some(image_value) = image {
            layer.insert("image".to_owned(), Self::String(image_value.clone()));
        }

        if let Some(agent) = agent_override_layer(*agent_kind, *agent_mode) {
            layer.insert("agent".to_owned(), Self::Object(agent));
        }

        if layer.is_empty() {
            Self::Null
        } else {
            Self::Object(layer)
        }
    }
}

/// Converts owned host overrides into a sparse JSON configuration layer.
///
/// This delegates to the borrowed implementation so both forms share one field
/// mapping and one set of sparse-output semantics.
impl From<ConfigOverrides> for Value {
    fn from(overrides: ConfigOverrides) -> Self {
        Self::from(&overrides)
    }
}

/// Builds the nested `agent` override object when any agent field is set.
///
/// Returns `None` for an empty agent override so the caller can omit the
/// `agent` key entirely.
fn agent_override_layer(
    kind: Option<AgentKind>,
    mode: Option<AgentMode>,
) -> Option<Map<String, Value>> {
    if kind.is_none() && mode.is_none() {
        return None;
    }

    let mut agent = Map::new();

    if let Some(kind_value) = kind {
        agent.insert(
            "kind".to_owned(),
            Value::String(kind_value.as_token().to_owned()),
        );
    }

    if let Some(mode_value) = mode {
        agent.insert(
            "mode".to_owned(),
            Value::String(mode_value.as_token().to_owned()),
        );
    }

    Some(agent)
}

/// Options controlling how podbot loads configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLoadOptions {
    /// Optional config-path hint supplied by the host (for example `--config`).
    ///
    /// If the path is present but does not exist, the loader ignores it and can
    /// fall back to discovery, matching the existing `podbot` CLI behaviour.
    ///
    /// Note: when `config_path_hint` is `Some`, `PODBOT_CONFIG_PATH` is ignored
    /// (even if the hinted path is missing). This avoids surprising behaviour
    /// where a missing explicit path would silently load an unrelated
    /// configuration via the process environment.
    pub config_path_hint: Option<Utf8PathBuf>,

    /// Whether to search standard discovery locations when no explicit config
    /// path is usable.
    pub discover_config: bool,

    /// High-precedence overrides supplied by the host application.
    pub overrides: ConfigOverrides,

    /// Command intent used for semantic validation after layer merging.
    pub command_intent: CommandIntent,
}

impl Default for ConfigLoadOptions {
    fn default() -> Self {
        Self {
            config_path_hint: None,
            discover_config: true,
            overrides: ConfigOverrides::default(),
            command_intent: CommandIntent::Any,
        }
    }
}
