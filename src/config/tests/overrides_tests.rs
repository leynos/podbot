//! Tests for the sparse JSON conversion of host configuration overrides.

use crate::config::{AgentKind, AgentMode, ConfigOverrides};
use rstest::rstest;

/// Builds `ConfigOverrides` from optional field values for conversion tests.
fn overrides_with(
    engine_socket: Option<&str>,
    image: Option<&str>,
    agent_kind: Option<AgentKind>,
    agent_mode: Option<AgentMode>,
) -> ConfigOverrides {
    ConfigOverrides {
        engine_socket: engine_socket.map(str::to_owned),
        image: image.map(str::to_owned),
        agent_kind,
        agent_mode,
    }
}

#[rstest]
#[case(ConfigOverrides::default(), serde_json::json!(null))]
#[case(
    ConfigOverrides {
        engine_socket: Some("unix:///run/podman/podman.sock".to_owned()),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"engine_socket": "unix:///run/podman/podman.sock"})
)]
#[case(
    ConfigOverrides {
        image: Some("ghcr.io/example/sandbox:latest".to_owned()),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"image": "ghcr.io/example/sandbox:latest"})
)]
#[case(
    ConfigOverrides {
        agent_kind: Some(AgentKind::Claude),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"agent": {"kind": "claude"}})
)]
#[case(
    ConfigOverrides {
        agent_kind: Some(AgentKind::Codex),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"agent": {"kind": "codex"}})
)]
#[case(
    ConfigOverrides {
        agent_kind: Some(AgentKind::Custom),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"agent": {"kind": "custom"}})
)]
#[case(
    ConfigOverrides {
        agent_mode: Some(AgentMode::Podbot),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"agent": {"mode": "podbot"}})
)]
#[case(
    ConfigOverrides {
        agent_mode: Some(AgentMode::CodexAppServer),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"agent": {"mode": "codex_app_server"}})
)]
#[case(
    ConfigOverrides {
        agent_mode: Some(AgentMode::Acp),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"agent": {"mode": "acp"}})
)]
#[case(
    ConfigOverrides {
        engine_socket: Some("unix:///run/podman/podman.sock".to_owned()),
        image: Some("ghcr.io/example/sandbox:latest".to_owned()),
        agent_kind: Some(AgentKind::Codex),
        agent_mode: Some(AgentMode::Acp),
    },
    serde_json::json!({
        "engine_socket": "unix:///run/podman/podman.sock",
        "image": "ghcr.io/example/sandbox:latest",
        "agent": {"kind": "codex", "mode": "acp"}
    })
)]
#[case(
    ConfigOverrides {
        image: Some("   ".to_owned()),
        ..ConfigOverrides::default()
    },
    serde_json::json!({"image": "   "})
)]
fn config_overrides_convert_to_sparse_json(
    #[case] overrides: ConfigOverrides,
    #[case] expected: serde_json::Value,
) {
    assert_eq!(serde_json::Value::from(&overrides), expected);
}

#[rstest]
#[case(Some("unix:///run/podman/podman.sock"), None)]
#[case(None, Some("ghcr.io/example/sandbox:latest"))]
fn config_overrides_omit_agent_for_non_agent_fields(
    #[case] engine_socket: Option<&str>,
    #[case] image: Option<&str>,
) {
    let overrides = overrides_with(engine_socket, image, None, None);
    let value = serde_json::Value::from(&overrides);

    assert!(
        value.get("agent").is_none(),
        "non-agent overrides must not emit an agent key: {value}"
    );
}

#[rstest]
fn config_overrides_full_conversion_has_no_extra_keys() {
    let overrides = overrides_with(
        Some("unix:///run/podman/podman.sock"),
        Some("ghcr.io/example/sandbox:latest"),
        Some(AgentKind::Codex),
        Some(AgentMode::Acp),
    );

    let value = serde_json::Value::from(&overrides);
    let top_level = value.as_object().expect("conversion yields an object");

    assert_eq!(top_level.len(), 3);
    assert!(top_level.contains_key("engine_socket"));
    assert!(top_level.contains_key("image"));

    let agent = top_level
        .get("agent")
        .and_then(serde_json::Value::as_object)
        .expect("agent override is an object");
    assert_eq!(agent.len(), 2);
}

#[rstest]
fn config_overrides_owned_conversion_matches_borrowed() {
    let overrides = overrides_with(
        Some("unix:///run/podman/podman.sock"),
        Some("ghcr.io/example/sandbox:latest"),
        Some(AgentKind::Codex),
        Some(AgentMode::Acp),
    );

    assert_eq!(
        serde_json::Value::from(overrides.clone()),
        serde_json::Value::from(&overrides)
    );
}
