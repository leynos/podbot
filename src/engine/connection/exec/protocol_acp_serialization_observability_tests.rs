//! Boundary observability tests for injected ACP serialization failures.
//!
//! The pure masker has no observability side effects; these tests inject a
//! failing serializer at each forwarding boundary and verify the existing
//! container-scoped diagnostic plus a single `serialization_failed` counter.

use std::io;
use std::pin::Pin;

use tokio::io::AsyncWrite;

use super::observability_tests::{
    EXPECTED_SPAN, PAYLOAD_SENTINEL, assert_single_counter_event, capture_future,
    initialize_frame_with_sentinel,
};
use crate::engine::connection::exec::acp_helpers::{
    ForwardingContext, forward_initial_acp_frame_with_serializer,
};
use crate::engine::connection::exec::acp_metrics::record_initial_frame_outcome;
use crate::engine::connection::exec::acp_runtime::WriteCmd;
use crate::engine::connection::exec::acp_test_support::{
    RecordingWriter, TEST_CONTAINER_ID, assert_event_fields, assert_no_payload, assert_span_fields,
    build_host_stdin,
};
use crate::engine::connection::exec::protocol::STDIN_BUFFER_CAPACITY;
use crate::engine::connection::exec::protocol::stdin_io::send_masked_initialize_frame_with_serializer;
use crate::github::test_support::RecordingMetrics;

const SERIALIZATION_FAILURE_MESSAGE: &str =
    "ACP frame JSON serialization failed after masking; forwarding unchanged";

fn injected_serialization_failure(_: &serde_json::Value) -> Result<Vec<u8>, serde_json::Error> {
    Err(serde_json::Error::io(io::Error::other(
        "injected serialization failure",
    )))
}

fn assert_boundary_diagnostics(logs: &str, recorder: &RecordingMetrics) {
    assert_event_fields(
        logs,
        Some(EXPECTED_SPAN),
        SERIALIZATION_FAILURE_MESSAGE,
        TEST_CONTAINER_ID,
    );
    assert_span_fields(logs, EXPECTED_SPAN, TEST_CONTAINER_ID);
    assert_no_payload(logs, PAYLOAD_SENTINEL);
    assert_single_counter_event(recorder, "serialization_failed", TEST_CONTAINER_ID);
}

#[tokio::test]
async fn injected_serialization_failure_at_direct_boundary_logs_and_counts_once() {
    let frame = initialize_frame_with_sentinel(b"\n").expect("initialize frame should serialize");
    let host_stdin = build_host_stdin(&frame)
        .await
        .expect("host stdin should accept initialize frame");
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_stdin);
    let input_writer = RecordingWriter::new();
    let captured_input = input_writer.clone();
    let mut container_input: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(input_writer);

    let (result, logs, recorder) = capture_future(async {
        forward_initial_acp_frame_with_serializer(
            &mut buffered_stdin,
            &mut container_input,
            ForwardingContext::new(TEST_CONTAINER_ID, record_initial_frame_outcome),
            injected_serialization_failure,
        )
        .await
    })
    .await;

    result.expect("serialization failure should forward the original frame");
    assert_eq!(captured_input.snapshot(), frame);
    assert_boundary_diagnostics(&logs, &recorder);
}

#[tokio::test]
async fn injected_serialization_failure_at_channel_boundary_logs_and_counts_once() {
    let frame = initialize_frame_with_sentinel(b"\n").expect("initialize frame should serialize");
    let host_stdin = build_host_stdin(&frame)
        .await
        .expect("host stdin should accept initialize frame");
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_stdin);
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);

    let (result, logs, recorder) = capture_future(async {
        send_masked_initialize_frame_with_serializer(
            &mut buffered_stdin,
            &sender,
            ForwardingContext::new(TEST_CONTAINER_ID, record_initial_frame_outcome),
            injected_serialization_failure,
        )
        .await
    })
    .await;

    assert!(
        result.expect("channel serialization failure should succeed"),
        "caller should continue pumping after the original frame is queued"
    );
    let command = receiver
        .recv()
        .await
        .expect("original frame should be queued on the channel");
    match command {
        WriteCmd::Forward(bytes) => assert_eq!(bytes, frame),
        WriteCmd::Synthesized(_) => {
            panic!("serialization failure should forward the original frame, not synthesize")
        }
    }
    assert_boundary_diagnostics(&logs, &recorder);
}
