//! Tests for the sparse JSON conversion of host configuration overrides.

use crate::config::{AgentKind, AgentMode, ConfigOverrides};
use proptest::prelude::*;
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

#[rstest]
#[case(0b0000)]
#[case(0b0001)]
#[case(0b0010)]
#[case(0b0011)]
#[case(0b0100)]
#[case(0b0101)]
#[case(0b0110)]
#[case(0b0111)]
#[case(0b1000)]
#[case(0b1001)]
#[case(0b1010)]
#[case(0b1011)]
#[case(0b1100)]
#[case(0b1101)]
#[case(0b1110)]
#[case(0b1111)]
fn config_overrides_cover_all_field_presence_patterns(#[case] mask: u8) {
    let overrides = ConfigOverrides {
        engine_socket: (mask & 0b0001 != 0).then_some("socket".to_owned()),
        image: (mask & 0b0010 != 0).then_some("image".to_owned()),
        agent_kind: (mask & 0b0100 != 0).then_some(AgentKind::Codex),
        agent_mode: (mask & 0b1000 != 0).then_some(AgentMode::Acp),
    };

    let mut expected_map = serde_json::Map::new();
    if let Some(socket) = &overrides.engine_socket {
        expected_map.insert("engine_socket".to_owned(), serde_json::json!(socket));
    }
    if let Some(image) = &overrides.image {
        expected_map.insert("image".to_owned(), serde_json::json!(image));
    }
    if overrides.agent_kind.is_some() || overrides.agent_mode.is_some() {
        let mut agent = serde_json::Map::new();
        if let Some(kind) = overrides.agent_kind {
            agent.insert("kind".to_owned(), serde_json::json!(kind.as_token()));
        }
        if let Some(mode) = overrides.agent_mode {
            agent.insert("mode".to_owned(), serde_json::json!(mode.as_token()));
        }
        expected_map.insert("agent".to_owned(), serde_json::Value::Object(agent));
    }
    let expected = if expected_map.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::Object(expected_map)
    };

    assert_eq!(serde_json::Value::from(&overrides), expected);
    assert_eq!(overrides.is_empty(), expected.is_null());
}

#[rstest]
fn config_overrides_preserve_empty_strings() {
    let overrides = ConfigOverrides {
        engine_socket: Some(String::new()),
        image: Some(String::new()),
        ..ConfigOverrides::default()
    };

    assert_eq!(
        serde_json::Value::from(&overrides),
        serde_json::json!({"engine_socket": "", "image": ""})
    );
    assert!(!overrides.is_empty());
}

/// Arbitrary valid UTF-8 text, including empty strings and control characters.
fn arbitrary_text() -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 0..12)
        .prop_map(|characters| characters.into_iter().collect())
}

/// Any `AgentKind` variant.
fn arbitrary_agent_kind() -> impl Strategy<Value = AgentKind> {
    prop_oneof![
        Just(AgentKind::Claude),
        Just(AgentKind::Codex),
        Just(AgentKind::Custom),
    ]
}

/// Any `AgentMode` variant.
fn arbitrary_agent_mode() -> impl Strategy<Value = AgentMode> {
    prop_oneof![
        Just(AgentMode::Podbot),
        Just(AgentMode::CodexAppServer),
        Just(AgentMode::Acp),
    ]
}

/// Arbitrary `ConfigOverrides` with independently optional fields.
fn arbitrary_overrides() -> impl Strategy<Value = ConfigOverrides> {
    (
        proptest::option::of(arbitrary_text()),
        proptest::option::of(arbitrary_text()),
        proptest::option::of(arbitrary_agent_kind()),
        proptest::option::of(arbitrary_agent_mode()),
    )
        .prop_map(
            |(engine_socket, image, agent_kind, agent_mode)| ConfigOverrides {
                engine_socket,
                image,
                agent_kind,
                agent_mode,
            },
        )
}

proptest! {
    #[test]
    fn config_overrides_property_preserves_sparse_mapping(overrides in arbitrary_overrides()) {
        let borrowed = serde_json::Value::from(&overrides);
        let owned = serde_json::Value::from(overrides.clone());

        prop_assert_eq!(
            &owned,
            &borrowed,
            "owned conversion must match borrowed conversion"
        );
        prop_assert_eq!(
            borrowed.is_null(),
            overrides.is_empty(),
            "null output must agree with ConfigOverrides::is_empty()"
        );

        if overrides.is_empty() {
            return Ok(());
        }

        let layer = borrowed
            .as_object()
            .expect("non-empty conversion yields an object");

        let expected_top_level_keys = [
            overrides.engine_socket.is_some(),
            overrides.image.is_some(),
            overrides.agent_kind.is_some() || overrides.agent_mode.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count();

        prop_assert_eq!(layer.len(), expected_top_level_keys);
        prop_assert_eq!(
            layer.contains_key("engine_socket"),
            overrides.engine_socket.is_some()
        );
        prop_assert_eq!(layer.contains_key("image"), overrides.image.is_some());
        prop_assert_eq!(
            layer.contains_key("agent"),
            overrides.agent_kind.is_some() || overrides.agent_mode.is_some()
        );

        if let Some(socket) = overrides.engine_socket.as_deref() {
            prop_assert_eq!(
                layer.get("engine_socket").and_then(serde_json::Value::as_str),
                Some(socket)
            );
        }
        if let Some(image) = overrides.image.as_deref() {
            prop_assert_eq!(
                layer.get("image").and_then(serde_json::Value::as_str),
                Some(image)
            );
        }

        match layer.get("agent").and_then(serde_json::Value::as_object) {
            Some(agent) => {
                let expected_agent_keys = [
                    overrides.agent_kind.is_some(),
                    overrides.agent_mode.is_some(),
                ]
                .into_iter()
                .filter(|present| *present)
                .count();
                prop_assert_eq!(agent.len(), expected_agent_keys);
                prop_assert_eq!(agent.contains_key("kind"), overrides.agent_kind.is_some());
                prop_assert_eq!(agent.contains_key("mode"), overrides.agent_mode.is_some());
                if let Some(kind) = overrides.agent_kind {
                    prop_assert_eq!(
                        agent.get("kind").and_then(serde_json::Value::as_str),
                        Some(kind.as_token())
                    );
                }
                if let Some(mode) = overrides.agent_mode {
                    prop_assert_eq!(
                        agent.get("mode").and_then(serde_json::Value::as_str),
                        Some(mode.as_token())
                    );
                }
            }
            None => {
                prop_assert!(
                    overrides.agent_kind.is_none() && overrides.agent_mode.is_none(),
                    "agent must be present exactly when an agent field is present"
                );
            }
        }
    }
}
