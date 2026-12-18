//! Observability contract tests for ACP initialization-frame masking.
//!
//! Each case captures `tracing` events and `metrics` counters through scoped,
//! non-global dispatchers and recorders attached to the awaited future. The
//! assertions cover container identifiers in logs, bounded outcome counters,
//! the DEBUG `acp_initial_frame` span on both async routes, and the absence of
//! frame payloads from diagnostics.

use std::future::Future;
use std::io;
use std::pin::Pin;

use rstest::rstest;
use tokio::io::AsyncWrite;

use crate::engine::connection::exec::acp_helpers::{
    MAX_FIRST_FRAME_BYTES, forward_initial_acp_frame_async, mask_acp_initialize_frame,
    mask_acp_initialize_frame_with_serializer,
};
use crate::engine::connection::exec::acp_runtime::WriteCmd;
use crate::engine::connection::exec::acp_test_support::{
    RecordingWriter, SharedLogBuffer, TEST_CONTAINER_ID, build_host_stdin, debug_tracing_dispatch,
    with_debug_tracing, with_recorded_metrics,
};
use crate::engine::connection::exec::protocol::STDIN_BUFFER_CAPACITY;
use crate::engine::connection::exec::protocol::stdin_io::send_masked_initialize_frame;
use crate::github::test_support::RecordingMetrics;

/// Distinctive payload text that logging assertions must never reveal.
const PAYLOAD_SENTINEL: &str = "PODBOT_ACP_PAYLOAD_SENTINEL";
/// Expected value of the counter's `operation` label.
const EXPECTED_OPERATION: &str = "acp_initialize";
/// Expected name of the counter emitted per inspected first frame.
const EXPECTED_COUNTER: &str = "podbot.acp.initialize_frames.total";
/// Expected name of the async boundary span.
const EXPECTED_SPAN: &str = "acp_initial_frame";

fn initialize_payload() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": { "readTextFile": true },
                "terminal": true
            },
            "clientInfo": {
                "name": PAYLOAD_SENTINEL,
                "version": "1.0.0"
            }
        }
    })
}

fn initialize_frame_with_sentinel(line_ending: &[u8]) -> Result<Vec<u8>, serde_json::Error> {
    let mut frame = serde_json::to_vec(&initialize_payload())?;
    frame.extend_from_slice(line_ending);
    Ok(frame)
}

fn session_new_frame_with_sentinel() -> Result<Vec<u8>, serde_json::Error> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "session/new",
        "params": { "cwd": format!("/workspace/{PAYLOAD_SENTINEL}") }
    });
    let mut frame = serde_json::to_vec(&payload)?;
    frame.push(b'\n');
    Ok(frame)
}

fn malformed_frame_with_sentinel() -> Result<Vec<u8>, serde_json::Error> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "initialize",
        "params": { "clientInfo": { "name": PAYLOAD_SENTINEL } }
    });
    let mut frame = serde_json::to_vec(&payload)?;
    frame.truncate(frame.len().saturating_sub(1));
    Ok(frame)
}

fn eof_frame_with_sentinel() -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&initialize_payload())
}

fn serialization_failure_frame() -> Result<Vec<u8>, serde_json::Error> {
    let mut frame = serde_json::to_vec(&initialize_payload())?;
    frame.extend_from_slice(b"  \r\n");
    Ok(frame)
}

/// Capture scoped tracing and metrics around a synchronous operation.
fn capture_sync<T>(run: impl FnOnce() -> T) -> (T, String, RecordingMetrics) {
    let logs = SharedLogBuffer::new();
    let dispatch = debug_tracing_dispatch(logs.clone());
    let recorder = RecordingMetrics::default();
    let output = tracing::dispatcher::with_default(&dispatch, || {
        metrics::with_local_recorder(&recorder, run)
    });
    (output, logs.contents(), recorder)
}

/// Capture scoped tracing and metrics on every poll of an awaited future.
async fn capture_future<F>(future: F) -> (F::Output, String, RecordingMetrics)
where
    F: Future,
{
    let logs = SharedLogBuffer::new();
    let dispatch = debug_tracing_dispatch(logs.clone());
    let recorder = RecordingMetrics::default();
    let output =
        with_debug_tracing(with_recorded_metrics(future, recorder.clone()), dispatch).await;
    (output, logs.contents(), recorder)
}

fn assert_single_counter_event(recorder: &RecordingMetrics, expected_outcome: &str) {
    let events = recorder.events();
    assert_eq!(
        events.len(),
        1,
        "expected exactly one counter event per inspected frame: {events:?}"
    );
    let event = events
        .first()
        .expect("exactly one counter event should leave a first entry");
    assert_eq!(event.name, EXPECTED_COUNTER);
    assert_eq!(event.value, 1);
    assert_eq!(
        event.labels.len(),
        2,
        "only bounded operation and outcome labels are permitted: {event:?}"
    );
    assert!(
        event
            .labels
            .contains(&(String::from("operation"), String::from(EXPECTED_OPERATION))),
        "counter should carry operation={EXPECTED_OPERATION}: {event:?}"
    );
    assert!(
        event
            .labels
            .contains(&(String::from("outcome"), String::from(expected_outcome))),
        "counter should carry outcome={expected_outcome}: {event:?}"
    );
    assert!(
        !event
            .labels
            .iter()
            .any(|(key, value)| key == "container_id" || value.contains(TEST_CONTAINER_ID)),
        "metric labels must not carry container_id or error text: {event:?}"
    );
}

fn assert_diagnostics_content(logs: &str, expect_span: bool) {
    assert!(
        logs.contains(TEST_CONTAINER_ID),
        "diagnostic output should include the container identifier: {logs}"
    );
    assert!(
        !logs.contains(PAYLOAD_SENTINEL),
        "diagnostic output must not reveal frame payload text: {logs}"
    );
    if expect_span {
        assert!(
            logs.contains(EXPECTED_SPAN),
            "diagnostic output should include the {EXPECTED_SPAN} span: {logs}"
        );
    }
}

/// Masking decisions exercised by the synchronous observability table.
#[derive(Clone, Copy, Debug)]
enum SyncDecisionCase {
    Masked,
    NotMaskable,
    MalformedJson,
    SerializationFailure,
}

impl SyncDecisionCase {
    const fn outcome_label(self) -> &'static str {
        match self {
            Self::Masked => "masked",
            Self::NotMaskable => "not_maskable",
            Self::MalformedJson => "deserialization_failed",
            Self::SerializationFailure => "serialization_failed",
        }
    }

    fn frame(self) -> Result<Vec<u8>, serde_json::Error> {
        match self {
            Self::Masked => initialize_frame_with_sentinel(b"\n"),
            Self::NotMaskable => session_new_frame_with_sentinel(),
            Self::MalformedJson => malformed_frame_with_sentinel(),
            Self::SerializationFailure => serialization_failure_frame(),
        }
    }

    fn run(self, frame: &[u8]) -> Vec<u8> {
        match self {
            Self::SerializationFailure => mask_acp_initialize_frame_with_serializer(
                frame,
                TEST_CONTAINER_ID,
                |_| -> Result<Vec<u8>, serde_json::Error> {
                    Err(serde_json::Error::io(io::Error::other(
                        "injected serialization failure",
                    )))
                },
            ),
            Self::Masked | Self::NotMaskable | Self::MalformedJson => {
                mask_acp_initialize_frame(frame, TEST_CONTAINER_ID)
            }
        }
    }
}

#[rstest]
#[case::masked(SyncDecisionCase::Masked)]
#[case::not_maskable(SyncDecisionCase::NotMaskable)]
#[case::malformed_json(SyncDecisionCase::MalformedJson)]
#[case::serialization_failure(SyncDecisionCase::SerializationFailure)]
fn masking_decisions_log_container_id_and_record_one_counter(#[case] case: SyncDecisionCase) {
    let frame = case.frame().expect("test frame should serialize");
    let (output, logs, recorder) = capture_sync(|| case.run(&frame));

    if matches!(case, SyncDecisionCase::SerializationFailure) {
        assert_eq!(
            output, frame,
            "serialization failure should return the original bytes intact"
        );
    }
    if matches!(case, SyncDecisionCase::Masked) {
        assert_ne!(output, frame, "masking should rewrite a maskable frame");
    }

    assert_single_counter_event(&recorder, case.outcome_label());
    assert_diagnostics_content(&logs, false);
}

#[tokio::test]
async fn oversized_initial_frame_records_metric_and_logs_container_id() {
    let mut oversized = vec![b'x'; MAX_FIRST_FRAME_BYTES + 1];
    let sentinel = PAYLOAD_SENTINEL.as_bytes();
    let prefix = oversized
        .get_mut(..sentinel.len())
        .expect("fixture should start with the sentinel");
    prefix.copy_from_slice(sentinel);

    let host_stdin = build_host_stdin(&oversized)
        .await
        .expect("host stdin should accept oversized bytes");
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_stdin);
    let input_writer = RecordingWriter::new();
    let captured_input = input_writer.clone();
    let mut container_input: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(input_writer);

    let (result, logs, recorder) = capture_future(async {
        forward_initial_acp_frame_async(
            &mut buffered_stdin,
            &mut container_input,
            TEST_CONTAINER_ID,
        )
        .await
    })
    .await;
    result.expect("oversized initial frame forwarding should succeed");

    assert_single_counter_event(&recorder, "oversized");
    assert_diagnostics_content(&logs, true);
    assert_eq!(
        captured_input.snapshot().len(),
        MAX_FIRST_FRAME_BYTES,
        "only the bounded first-frame buffer should be forwarded before streaming resumes"
    );
}

#[tokio::test]
async fn eof_before_newline_records_metric_and_logs_container_id() {
    let frame = eof_frame_with_sentinel().expect("EOF fixture should serialize");
    let host_stdin = build_host_stdin(&frame)
        .await
        .expect("host stdin should accept EOF fixture");
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_stdin);
    let input_writer = RecordingWriter::new();
    let captured_input = input_writer.clone();
    let mut container_input: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(input_writer);

    let (result, logs, recorder) = capture_future(async {
        forward_initial_acp_frame_async(
            &mut buffered_stdin,
            &mut container_input,
            TEST_CONTAINER_ID,
        )
        .await
    })
    .await;
    result.expect("EOF initial frame forwarding should succeed");

    assert_single_counter_event(&recorder, "eof_before_newline");
    assert_diagnostics_content(&logs, true);
    assert_eq!(
        captured_input.snapshot(),
        frame,
        "EOF fixture should be forwarded unchanged"
    );
}

#[tokio::test]
async fn masked_initial_frame_emits_span_and_records_metric() {
    let frame = initialize_frame_with_sentinel(b"\n").expect("initialize frame should serialize");
    let host_stdin = build_host_stdin(&frame)
        .await
        .expect("host stdin should accept initialize frame");
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_stdin);
    let input_writer = RecordingWriter::new();
    let captured_input = input_writer.clone();
    let mut container_input: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(input_writer);

    let (result, logs, recorder) = capture_future(async {
        forward_initial_acp_frame_async(
            &mut buffered_stdin,
            &mut container_input,
            TEST_CONTAINER_ID,
        )
        .await
    })
    .await;
    result.expect("masked initial frame forwarding should succeed");

    assert_single_counter_event(&recorder, "masked");
    assert_diagnostics_content(&logs, true);
    assert_ne!(
        captured_input.snapshot(),
        frame,
        "maskable initialize frame should be rewritten"
    );
}

#[tokio::test]
async fn channel_route_masked_frame_emits_span_and_records_metric() {
    let frame = initialize_frame_with_sentinel(b"\n").expect("initialize frame should serialize");
    let host_stdin = build_host_stdin(&frame)
        .await
        .expect("host stdin should accept initialize frame");
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_stdin);
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);

    let (result, logs, recorder) = capture_future(async {
        send_masked_initialize_frame(&mut buffered_stdin, &sender, TEST_CONTAINER_ID).await
    })
    .await;
    assert!(
        result.expect("channel masking should succeed"),
        "caller should continue pumping after the masked frame is queued"
    );

    let command = receiver
        .recv()
        .await
        .expect("masked frame should be queued on the channel");
    match command {
        WriteCmd::Forward(bytes) => {
            assert_ne!(
                bytes, frame,
                "maskable initialize frame should be rewritten"
            );
        }
        WriteCmd::Synthesized(_) => {
            panic!("masked initialize frame should be forwarded, not synthesized")
        }
    }

    assert_single_counter_event(&recorder, "masked");
    assert_diagnostics_content(&logs, true);
}
