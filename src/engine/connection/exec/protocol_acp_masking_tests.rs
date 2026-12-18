//! Unit tests for `mask_acp_initialize_frame`, covering blocked-capability
//! removal, preservation of unrelated capabilities, and pass-through of
//! non-initialize or malformed frames.

use proptest::prelude::*;
use rstest::rstest;

use super::{
    check_masked_client_capabilities, client_capabilities, initialize_frame,
    initialize_frame_with_capabilities, initialize_with_only_blocked_capabilities,
    malformed_initialize_bytes, mask_acp_initialize_frame, params, parse_frame_payload,
    session_new_bytes, split_frame_line_ending,
};
use crate::engine::connection::exec::acp_helpers::read_and_mask_initial_acp_frame;
use crate::engine::connection::exec::acp_mask::MaskDecision;
use crate::engine::connection::exec::acp_metrics::InitialFrameOutcome;
use crate::engine::connection::exec::acp_test_support::{TEST_CONTAINER_ID, build_host_stdin};

#[rstest]
#[case("\n")]
#[case("\r\n")]
fn mask_acp_initialize_frame_removes_blocked_capabilities(#[case] line_ending: &str) {
    let frame = initialize_frame(line_ending).expect("initialize frame should serialize");
    let masked = mask_acp_initialize_frame(&frame).bytes;
    let payload = parse_frame_payload(&masked).expect("frame should contain JSON payload");

    assert_eq!(
        split_frame_line_ending(&masked).1,
        line_ending.as_bytes(),
        "line ending should be preserved"
    );
    check_masked_client_capabilities(&payload)
        .expect("blocked client capabilities should be masked");
}

#[test]
fn mask_acp_initialize_frame_removes_empty_client_capabilities() {
    let frame =
        initialize_with_only_blocked_capabilities("\n").expect("initialize frame should serialize");
    let masked = mask_acp_initialize_frame(&frame).bytes;
    let payload = parse_frame_payload(&masked).expect("frame should contain JSON payload");
    let masked_params = params(&payload).expect("initialize params should remain present");

    assert!(
        !masked_params.contains_key("clientCapabilities"),
        "clientCapabilities should be removed when all entries are masked"
    );
    assert_eq!(
        masked_params.get("protocolVersion"),
        Some(&serde_json::json!(1)),
        "protocolVersion should remain unchanged"
    );
    assert_eq!(
        masked_params.get("clientInfo"),
        Some(&serde_json::json!({
            "name": "podbot-tests",
            "version": "1.0.0"
        })),
        "clientInfo should remain unchanged"
    );
}

#[rstest]
#[case(
    serde_json::json!({
        "fs": { "readTextFile": true },
        "auth": { "token": true }
    }),
    &["fs"],
    &["auth"]
)]
#[case(
    serde_json::json!({
        "terminal": true,
        "logging": { "level": "info" }
    }),
    &["terminal"],
    &["logging"]
)]
#[case(
    serde_json::json!({
        "fs": { "readTextFile": true },
        "terminal": true,
        "auth": { "token": true },
        "logging": { "level": "debug" }
    }),
    &["fs", "terminal"],
    &["auth", "logging"]
)]
fn mask_acp_initialize_frame_preserves_unrelated_capabilities(
    #[case] capabilities: serde_json::Value,
    #[case] removed_capabilities: &[&str],
    #[case] preserved_capabilities: &[&str],
) {
    let frame = initialize_frame_with_capabilities(&capabilities, "\n")
        .expect("initialize frame should serialize");
    let masked = mask_acp_initialize_frame(&frame).bytes;
    let result = parse_frame_payload(&masked).expect("frame should contain JSON payload");
    let caps = client_capabilities(&result).expect("clientCapabilities should remain");

    for capability in removed_capabilities {
        assert!(
            !caps.contains_key(*capability),
            "{capability} should be removed"
        );
    }
    for capability in preserved_capabilities {
        assert!(
            caps.contains_key(*capability),
            "{capability} should be preserved"
        );
    }
}

#[test]
fn mask_acp_initialize_frame_passes_through_frame_without_line_ending() {
    let frame =
        initialize_with_only_blocked_capabilities("").expect("initialize frame should serialize");
    let masked = mask_acp_initialize_frame(&frame).bytes;

    assert!(
        !masked.ends_with(b"\n"),
        "masked frame should not gain a trailing newline"
    );
    let result: serde_json::Value =
        serde_json::from_slice(&masked).expect("result should be valid JSON");
    let masked_params = params(&result).expect("params should remain");
    assert!(
        masked_params.get("clientCapabilities").is_none(),
        "capabilities should still be masked even without a line ending"
    );
}

#[test]
fn mask_acp_initialize_frame_leaves_non_initialize_messages_unchanged() {
    let mut frame = session_new_bytes();
    frame.push(b'\n');

    assert_eq!(mask_acp_initialize_frame(&frame).bytes, frame);
}

#[test]
fn mask_acp_initialize_frame_leaves_malformed_input_unchanged() {
    let frame = malformed_initialize_bytes();

    assert_eq!(mask_acp_initialize_frame(&frame).bytes, frame);
}

#[rstest]
#[case::null(b"null\r\n")]
#[case::array(b"[1, 2]\n")]
#[case::scalar(b"true")]
#[case::non_object_params(b"{ \"method\": \"initialize\", \"params\": [] }\n")]
#[case::non_object_capabilities(
    b"{\"method\":\"initialize\",\"params\":{\"clientCapabilities\":false}}\r\n"
)]
#[case::unblocked_capabilities(
    b"{ \"method\": \"initialize\", \"params\": { \"clientCapabilities\": { \"other\": 1 } } }\n"
)]
#[case::invalid_utf8(b"\xff\n")]
fn unmaskable_frames_remain_byte_exact(#[case] frame: &[u8]) {
    let forwarded = mask_acp_initialize_frame(frame).bytes;
    assert_eq!(
        forwarded, frame,
        "unmaskable bytes must be forwarded verbatim"
    );
}

proptest! {
    #[test]
    fn masking_preserves_unknown_fields_and_line_endings(
        text in ".{0,64}",
        number in any::<i64>(),
        terminal in any::<bool>(),
        line_ending in prop::sample::select(vec!["", "\n", "\r\n"]),
    ) {
        let input = serde_json::json!({
            "method": "initialize",
            "extension": text,
            "params": {
                "extension": number,
                "clientCapabilities": {
                    "terminal": terminal,
                    "fs": { "readTextFile": true },
                    "extension": { "text": text, "number": number }
                }
            }
        });
        let expected = serde_json::json!({
            "method": "initialize",
            "extension": text,
            "params": {
                "extension": number,
                "clientCapabilities": {
                    "extension": { "text": text, "number": number }
                }
            }
        });
        let mut frame = serde_json::to_vec(&input)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        frame.extend_from_slice(line_ending.as_bytes());
        let mut expected_frame = serde_json::to_vec(&expected)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        expected_frame.extend_from_slice(line_ending.as_bytes());

        let masked = mask_acp_initialize_frame(&frame).bytes;
        prop_assert_eq!(masked, expected_frame);
    }
}

/// Assert that the captured event matching `line_marker` rendered a non-empty
/// `error` field.
///
/// `#[traced_test]` writes each event on its own line, so the field is the
/// remainder of the matching line after `error=`. The helper receives the
/// lines because `logs_assert` is injected into the annotated test body only.
fn assert_error_field_has_content(lines: &[&str], line_marker: &str) -> Result<(), String> {
    let matching = lines
        .iter()
        .find(|line| line.contains(line_marker))
        .ok_or_else(|| format!("no captured line contained {line_marker:?}"))?;
    let field = matching
        .split_once("error=")
        .map(|(_, rest)| rest.trim())
        .unwrap_or_default();
    if field.is_empty() {
        Err(format!(
            "event should carry a non-empty error field: {matching}"
        ))
    } else {
        Ok(())
    }
}

/// Assert that the captured event matching `line_marker` carries no `error`
/// field.
fn assert_no_error_field(lines: &[&str], line_marker: &str) -> Result<(), String> {
    let matching = lines
        .iter()
        .find(|line| line.contains(line_marker))
        .ok_or_else(|| format!("no captured line contained {line_marker:?}"))?;
    if matching.contains("error=") {
        Err(format!("event must not carry an error field: {matching}"))
    } else {
        Ok(())
    }
}

/// `#[traced_test]` installs one process-global subscriber before any callsite
/// initializes, so concurrent tests cannot race the callsite-interest cache.
/// The scoped `with_default` helper used previously did race and failed
/// intermittently in full-suite runs.
/// Drive the shared reader boundary under the global tracing subscriber so
/// the reader's diagnostic for `frame` is captured.
fn read_initial_frame_for_diagnostics(frame: &[u8]) -> MaskDecision {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime should build");
    let host_stdin = runtime
        .block_on(build_host_stdin(frame))
        .expect("host stdin should accept frame");
    let mut buffered_stdin = tokio::io::BufReader::new(host_stdin);
    runtime
        .block_on(read_and_mask_initial_acp_frame(
            &mut buffered_stdin,
            TEST_CONTAINER_ID,
        ))
        .expect("reader boundary should inspect frame")
}

#[test]
#[tracing_test::traced_test]
fn malformed_frames_report_deserialization_failure_with_error() {
    let mut frame = malformed_initialize_bytes();
    frame.push(b'\n');
    let decision = read_initial_frame_for_diagnostics(&frame);
    assert_eq!(decision.outcome, InitialFrameOutcome::DeserializationFailed);
    assert_eq!(decision.bytes, frame);

    assert!(
        logs_contain("ACP frame JSON deserialization failed; forwarding unchanged"),
        "expected deserialization message"
    );
    logs_assert(|lines: &[&str]| {
        assert_error_field_has_content(lines, "ACP frame JSON deserialization failed")
    });
}

#[test]
#[tracing_test::traced_test]
fn unmaskable_frames_report_the_guard_without_an_error_field() {
    let mut frame = session_new_bytes();
    frame.push(b'\n');
    let decision = read_initial_frame_for_diagnostics(&frame);
    assert_eq!(decision.outcome, InitialFrameOutcome::NotMaskable);
    assert_eq!(decision.bytes, frame);

    assert!(
        logs_contain("ACP frame is not a maskable initialize request; forwarding unchanged"),
        "expected unmaskable message"
    );
    logs_assert(|lines: &[&str]| assert_no_error_field(lines, "not a maskable initialize request"));
}

/// `serde_json::Value` always serialises, so the failure branch is unreachable
/// through masking; call the diagnostic directly with a constructed error.
#[test]
#[tracing_test::traced_test]
fn serialization_failure_reports_error_field() {
    let error = serde_json::to_vec(&std::collections::BTreeMap::from([(vec![1_u8], 1_u8)]))
        .expect_err("non-string map keys cannot be serialized");
    super::super::super::acp_helpers::log_frame_serialization_failure(&error, TEST_CONTAINER_ID);

    assert!(
        logs_contain("ACP frame JSON serialization failed after masking; forwarding unchanged"),
        "expected serialization message"
    );
    logs_assert(|lines: &[&str]| {
        assert_error_field_has_content(lines, "ACP frame JSON serialization failed after masking")
    });
}
