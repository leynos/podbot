//! Unit tests for `mask_acp_initialize_frame`, covering blocked-capability
//! removal, preservation of unrelated capabilities, and pass-through of
//! non-initialize or malformed frames.

use std::sync::{Arc, Mutex};

use proptest::prelude::*;
use rstest::rstest;

use super::{
    check_masked_client_capabilities, client_capabilities, initialize_frame,
    initialize_frame_with_capabilities, initialize_with_only_blocked_capabilities,
    malformed_initialize_bytes, mask_acp_initialize_frame, params, parse_frame_payload,
    session_new_bytes, split_frame_line_ending,
};

#[rstest]
#[case("\n")]
#[case("\r\n")]
fn mask_acp_initialize_frame_removes_blocked_capabilities(#[case] line_ending: &str) {
    let frame = initialize_frame(line_ending).expect("initialize frame should serialize");
    let masked = mask_acp_initialize_frame(&frame);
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
    let masked = mask_acp_initialize_frame(&frame);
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
    let masked = mask_acp_initialize_frame(&frame);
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
    let masked = mask_acp_initialize_frame(&frame);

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

    assert_eq!(mask_acp_initialize_frame(&frame), frame);
}

#[test]
fn mask_acp_initialize_frame_leaves_malformed_input_unchanged() {
    let frame = malformed_initialize_bytes();

    assert_eq!(mask_acp_initialize_frame(&frame), frame);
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
    let forwarded = mask_acp_initialize_frame(frame);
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

        let masked = mask_acp_initialize_frame(&frame);
        prop_assert_eq!(masked, expected_frame);
    }
}

/// Capture the DEBUG events a `tracing` call emits while `run_test` executes.
///
/// The subscriber is scoped to the closure, so no global subscriber is
/// installed and concurrent tests keep their own buffers. Returns `Result` so
/// callers report capture failures with test-specific context.
fn capture_debug_logs(run_test: impl FnOnce()) -> Result<String, String> {
    let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer = SharedLogBuffer {
        buffer: Arc::clone(&buffer),
    };
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .without_time()
        .with_ansi(false)
        .with_writer(writer)
        .finish();

    tracing::subscriber::with_default(subscriber, run_test);

    let bytes = buffer
        .lock()
        .map_err(|error| format!("log buffer lock should not be poisoned: {error}"))?
        .clone();
    String::from_utf8(bytes).map_err(|error| format!("logs should be UTF-8: {error}"))
}

/// Assert that a captured event rendered the `error` field with content.
fn assert_error_field_has_content(logs: &str) {
    let field = logs
        .split_once("error=")
        .map(|(_, rest)| rest.trim())
        .unwrap_or_default();
    assert!(
        !field.is_empty(),
        "event should carry a non-empty error field: {logs}"
    );
}

#[derive(Clone)]
struct SharedLogBuffer {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for SharedLogBuffer {
    type Writer = SharedLogWriter;

    fn make_writer(&'writer self) -> Self::Writer {
        SharedLogWriter {
            buffer: Arc::clone(&self.buffer),
        }
    }
}

struct SharedLogWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl std::io::Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut buffer = self
            .buffer
            .lock()
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn malformed_frames_report_deserialization_failure_with_error() {
    let frame = malformed_initialize_bytes();
    let logs = capture_debug_logs(|| {
        assert_eq!(mask_acp_initialize_frame(&frame), frame);
    })
    .expect("deserialization logs should be captured");

    assert!(
        logs.contains("ACP frame JSON deserialization failed; forwarding unchanged"),
        "expected deserialization message: {logs}"
    );
    assert_error_field_has_content(&logs);
}

#[test]
fn unmaskable_frames_report_the_guard_without_an_error_field() {
    let mut frame = session_new_bytes();
    frame.push(b'\n');
    let logs = capture_debug_logs(|| {
        assert_eq!(mask_acp_initialize_frame(&frame), frame);
    })
    .expect("unmaskable logs should be captured");

    assert!(
        logs.contains("ACP frame is not a maskable initialize request; forwarding unchanged"),
        "expected unmaskable message: {logs}"
    );
    assert!(
        !logs.contains("error="),
        "unmaskable events must not carry an error field: {logs}"
    );
}

/// `serde_json::Value` always serialises, so the failure branch is unreachable
/// through masking; call the diagnostic directly with a constructed error.
#[test]
fn serialization_failure_reports_error_field() {
    let error = serde_json::to_vec(&std::collections::BTreeMap::from([(vec![1_u8], 1_u8)]))
        .expect_err("non-string map keys cannot be serialized");
    let logs = capture_debug_logs(|| {
        super::super::super::acp_helpers::log_frame_serialization_failure(&error);
    })
    .expect("serialization logs should be captured");

    assert!(
        logs.contains("ACP frame JSON serialization failed after masking; forwarding unchanged"),
        "expected serialization message: {logs}"
    );
    assert_error_field_has_content(&logs);
}
