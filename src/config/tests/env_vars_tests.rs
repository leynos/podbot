//! Unit tests for the environment-variable configuration layer.
//!
//! The collector is application-owned: `OrthoConfig`'s `CsvEnv` is not used, so
//! these tests pin podbot's own mapping, parsing, and nested-object behaviour.

use std::collections::HashMap;

use mockable::MockEnv;
use ortho_config::serde_json::json;
use rstest::rstest;

use crate::config::env_vars::collect_env_vars;

/// Build a mock environment from the supplied name/value pairs.
fn env_with(values: &[(&str, &str)]) -> MockEnv {
    let map: HashMap<String, String> = values
        .iter()
        .map(|(key, value)| (String::from(*key), String::from(*value)))
        .collect();
    let mut env = MockEnv::new();
    env.expect_string()
        .returning(move |key| map.get(key).cloned());
    env
}

#[rstest]
fn absent_variables_produce_null() {
    let env = env_with(&[]);

    let value = collect_env_vars(&env).expect("an empty environment should collect");

    assert!(value.is_null(), "no configured variables must yield null");
}

#[rstest]
fn sibling_variables_merge_into_one_nested_object() {
    let env = env_with(&[("PODBOT_AGENT_KIND", "codex"), ("PODBOT_AGENT_MODE", "acp")]);

    let value = collect_env_vars(&env).expect("the sibling variables should collect");

    assert_eq!(
        value,
        json!({"agent": {"kind": "codex", "mode": "acp"}}),
        "siblings must share one agent object rather than replacing it"
    );
}

#[rstest]
fn string_lists_trim_entries_and_drop_empties() {
    let env = env_with(&[("PODBOT_AGENT_ARGS", " --flag , ,value ,")]);

    let value = collect_env_vars(&env).expect("the list should collect");

    assert_eq!(value, json!({"agent": {"args": ["--flag", "value"]}}));
}

#[rstest]
#[case("PODBOT_SANDBOX_PRIVILEGED", "maybe", "expected bool")]
#[case("PODBOT_GITHUB_APP_ID", "not-a-number", "expected unsigned integer")]
fn typed_variables_reject_unparsable_values(
    #[case] name: &str,
    #[case] value: &str,
    #[case] expected_reason: &str,
) {
    let env = env_with(&[(name, value)]);

    let error = collect_env_vars(&env).expect_err("the invalid value must fail");

    assert!(
        error.to_string().contains(expected_reason),
        "the diagnostic must name the expected type: {error}"
    );
}
