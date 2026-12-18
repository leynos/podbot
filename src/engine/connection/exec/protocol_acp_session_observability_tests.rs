//! Session-level ACP observability wiring tests.
//!
//! Drives the production protocol coordinator through both stdin forwarding
//! routes with a request container identifier distinct from the shared test
//! constant, so a wiring regression cannot pass by reusing a test fixture.

use std::io;

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use futures_util::stream;
use rstest::rstest;
use tokio::io::AsyncWriteExt;

use super::observability_tests::{
    EXPECTED_SPAN, MASKED_FRAME_MESSAGE, PAYLOAD_SENTINEL, assert_single_counter_event,
    initialize_frame_with_sentinel,
};
use crate::engine::connection::exec::acp_mask::mask_acp_initialize_frame;
use crate::engine::connection::exec::acp_test_support::{
    CapturedSessionRun, SharedLogBuffer, TEST_CONTAINER_ID, assert_event_fields, assert_no_payload,
    assert_span_fields, debug_tracing_dispatch, run_policy_session_async,
};
use crate::engine::connection::exec::session::CapabilityPolicy;
use crate::github::test_support::RecordingMetrics;

const SESSION_CONTAINER_ID: &str = "session-wiring-container";
const OUTPUT_FRAME: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n";

/// Build a closed host-stdin reader pre-loaded with `bytes`.
async fn closed_host_stdin(bytes: &[u8]) -> io::Result<tokio::io::DuplexStream> {
    let capacity = bytes.len().max(1);
    let (mut writer, reader) = tokio::io::duplex(capacity);
    writer.write_all(bytes).await?;
    drop(writer);
    Ok(reader)
}

/// Drive one policy session under scoped tracing and metrics capture.
///
/// Both stdin routes run inside spawned Tokio tasks. A per-poll future wrapper
/// drops the dispatch and recorder guards while a spawned task is polled, so a
/// current-thread runtime is driven inside the scoped guards instead.
fn run_session_captured(
    policy: CapabilityPolicy,
    frame: &[u8],
) -> (CapturedSessionRun, String, RecordingMetrics) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime should build");
    let logs = SharedLogBuffer::new();
    let dispatch = debug_tracing_dispatch(logs.clone());
    let recorder = RecordingMetrics::default();
    let run = tracing::dispatcher::with_default(&dispatch, || {
        metrics::with_local_recorder(&recorder, || {
            runtime.block_on(async {
                let host_stdin = closed_host_stdin(frame)
                    .await
                    .expect("host stdin should accept initialize frame");
                let output = stream::iter([Ok::<LogOutput, BollardError>(LogOutput::StdOut {
                    message: OUTPUT_FRAME.to_vec().into(),
                })]);
                run_policy_session_async(SESSION_CONTAINER_ID, policy, host_stdin, output).await
            })
        })
    })
    .expect("policy session harness should succeed");
    (run, logs.contents(), recorder)
}

fn assert_session_diagnostics(logs: &str) {
    assert_event_fields(
        logs,
        Some(EXPECTED_SPAN),
        MASKED_FRAME_MESSAGE,
        SESSION_CONTAINER_ID,
    );
    assert_span_fields(logs, EXPECTED_SPAN, SESSION_CONTAINER_ID);
    assert_no_payload(logs, PAYLOAD_SENTINEL);
    assert!(
        !logs.contains(TEST_CONTAINER_ID),
        "session diagnostics must use the request container id: {logs}"
    );
}

#[rstest]
#[case::mask_only_non_enforcing(CapabilityPolicy::MaskOnly)]
#[case::mask_and_deny_runtime_enforcing(CapabilityPolicy::MaskAndDeny)]
fn session_wiring_uses_request_container_id_and_records_masked_frame(
    #[case] policy: CapabilityPolicy,
) {
    let frame = initialize_frame_with_sentinel(b"\n").expect("initialize frame should serialize");
    let expected = mask_acp_initialize_frame(&frame);
    let (run, logs, recorder) = run_session_captured(policy, &frame);

    assert!(
        run.result.is_ok(),
        "{policy:?} session should succeed: {:?}",
        run.result
    );
    assert_eq!(
        run.container_input.bytes(),
        expected.bytes,
        "{policy:?} should forward the masked initialize frame"
    );
    assert_session_diagnostics(&logs);
    assert_single_counter_event(&recorder, "masked", SESSION_CONTAINER_ID);
}
