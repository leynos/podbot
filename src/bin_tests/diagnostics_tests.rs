//! Tests for the `PODBOT_LOG` diagnostic level parser and subscriber setup.

use rstest::rstest;

use super::super::{init_diagnostics, parse_diagnostic_level};

/// `PODBOT_LOG` accepts the standard tracing levels case-insensitively and
/// treats unset, empty, or `off` as disabled.
#[rstest]
#[case(None, None)]
#[case(Some(""), None)]
#[case(Some("off"), None)]
#[case(Some("OFF"), None)]
#[case(Some("error"), Some(tracing::Level::ERROR))]
#[case(Some("warn"), Some(tracing::Level::WARN))]
#[case(Some("info"), Some(tracing::Level::INFO))]
#[case(Some("debug"), Some(tracing::Level::DEBUG))]
#[case(Some("trace"), Some(tracing::Level::TRACE))]
#[case(Some("DEBUG"), Some(tracing::Level::DEBUG))]
#[case(Some("  debug  "), Some(tracing::Level::DEBUG))]
#[case(Some(" off "), None)]
fn parse_diagnostic_level_accepts_supported_values(
    #[case] value: Option<&str>,
    #[case] expected: Option<tracing::Level>,
) {
    assert_eq!(
        parse_diagnostic_level(value).expect("supported values should parse"),
        expected
    );
}

/// Unrecognised `PODBOT_LOG` values are rejected with the variable name.
#[test]
fn parse_diagnostic_level_rejects_unknown_values() {
    let error =
        parse_diagnostic_level(Some("verbose")).expect_err("unknown values should be rejected");
    assert!(
        error.to_string().contains("PODBOT_LOG"),
        "error should name the variable: {error}"
    );
}

/// The accepted set is closed: after trimming and ASCII case folding, only the
/// five level names map to a level, `""` and `off` map to disabled, and every
/// other string is rejected with an error naming the variable.
#[test]
fn parse_diagnostic_level_matches_the_trimmed_case_folded_contract() {
    use proptest::prelude::*;

    const LEVELS: [(tracing::Level, &str); 5] = [
        (tracing::Level::ERROR, "error"),
        (tracing::Level::WARN, "warn"),
        (tracing::Level::INFO, "info"),
        (tracing::Level::DEBUG, "debug"),
        (tracing::Level::TRACE, "trace"),
    ];

    proptest!(|(
        level_index in 0usize..5,
        char_mask in 0u8..=31,
        prefix in "[ \t\n\r]*",
        suffix in "[ \t\n\r]*",
        invalid in "[ -~]*",
    )| {
        let (level, name) = LEVELS
            .get(level_index)
            .copied()
            .expect("level_index is bounded by the proptest strategy");
        let mutated: String = name
            .chars()
            .enumerate()
            .map(|(index, ch)| {
                if char_mask & (1 << index) != 0 {
                    ch.to_ascii_uppercase()
                } else {
                    ch
                }
            })
            .collect();
        let accepted = format!("{prefix}{mutated}{suffix}");
        prop_assert_eq!(
            parse_diagnostic_level(Some(&accepted)).expect("a level name should parse"),
            Some(level)
        );

        let disabled = format!("{prefix}off{suffix}");
        prop_assert_eq!(
            parse_diagnostic_level(Some(&disabled)).expect("off should parse"),
            None
        );

        let normalized = invalid.trim().to_ascii_lowercase();
        let result = parse_diagnostic_level(Some(&invalid));
        match normalized.as_str() {
            "" | "off" => prop_assert_eq!(result.expect("empty/off should parse"), None),
            "error" => prop_assert_eq!(result.expect("error should parse"), Some(tracing::Level::ERROR)),
            "warn" => prop_assert_eq!(result.expect("warn should parse"), Some(tracing::Level::WARN)),
            "info" => prop_assert_eq!(result.expect("info should parse"), Some(tracing::Level::INFO)),
            "debug" => prop_assert_eq!(result.expect("debug should parse"), Some(tracing::Level::DEBUG)),
            "trace" => prop_assert_eq!(result.expect("trace should parse"), Some(tracing::Level::TRACE)),
            _ => {
                let error = result.expect_err("unknown values should be rejected");
                prop_assert!(error.to_string().contains("PODBOT_LOG"));
            }
        }
    });
}

/// The diagnostics initializer reads `PODBOT_LOG` through the injected
/// reader, so an unrecognised value fails without touching the process
/// environment.
#[test]
fn init_diagnostics_reads_the_injected_environment() {
    let mut env = mockable::MockEnv::new();
    env.expect_string()
        .withf(|key| key == "PODBOT_LOG")
        .returning(|_| Some(String::from("verbose")));

    let error = init_diagnostics(&env).expect_err("an invalid PODBOT_LOG value should be rejected");
    assert!(
        error.to_string().contains("PODBOT_LOG"),
        "error should name the variable: {error}"
    );
}
