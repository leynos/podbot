//! Task-abort, coordinator-race, and session-isolation tests for ACP buffering.

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use futures_util::stream;
use rstest::rstest;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;
use crate::engine::connection::exec::acp_runtime::{SINK_CHANNEL_CAPACITY, WriteCmd};
use crate::engine::connection::exec::acp_test_support::{
    AdversarialWriter, ObservedReader, ScriptedReader, ScriptedStep, WriterMode, jsonrpc_frame,
    run_policy_session_async, wait_for_writer_drop,
};
use crate::engine::connection::exec::session::CapabilityPolicy;

fn partial_script_steps(script: PartialScript) -> Vec<ScriptedStep> {
    partial_chunks(script)
        .into_iter()
        .map(ScriptedStep::Data)
        .collect()
}

#[rstest]
#[case::empty(PartialScript::Empty)]
#[case::one_chunk(PartialScript::OneChunk)]
#[case::two_chunks(PartialScript::TwoChunks)]
#[tokio::test]
async fn aborting_direct_forwarding_task_during_buffering_cleans_resources(
    #[case] script: PartialScript,
) {
    let (reader, reader_handle) = ScriptedReader::new(partial_script_steps(script));
    let (container_input, probe) = AdversarialWriter::boxed(WriterMode::Accepting);
    let task = tokio::spawn(forward_host_stdin_to_exec_async(
        reader,
        container_input,
        true,
        String::from(TEST_CONTAINER_ID),
    ));
    timeout(DEADLOCK_GUARD, reader_handle.checkpoint().notified())
        .await
        .expect("task should reach stall checkpoint");
    task.abort();
    let joined = timeout(DEADLOCK_GUARD, task)
        .await
        .expect("aborted task should join");
    assert!(joined.expect_err("abort must cancel").is_cancelled());
    assert!(probe.bytes().is_empty(), "aborted task must write nothing");
    assert!(
        !probe.shutdown_observed(),
        "abort drops the writer without shutdown"
    );
    assert!(probe.dropped(), "abort should drop the writer");
    assert!(reader_handle.dropped(), "abort should drop the reader");
}

#[tokio::test]
async fn aborting_channel_forwarding_task_releases_sender_without_forwarding() {
    let (first, _second, _tail) = initialize_parts();
    let (reader, reader_handle) = ScriptedReader::new(vec![ScriptedStep::Data(first)]);
    let (sender, mut receiver) = mpsc::channel::<WriteCmd>(SINK_CHANNEL_CAPACITY);
    let task = tokio::spawn(forward_host_stdin_to_channel(
        reader,
        sender,
        true,
        String::from(TEST_CONTAINER_ID),
    ));
    timeout(DEADLOCK_GUARD, reader_handle.checkpoint().notified())
        .await
        .expect("task should reach stall checkpoint");
    task.abort();
    let joined = timeout(DEADLOCK_GUARD, task)
        .await
        .expect("aborted task should join");
    assert!(joined.expect_err("abort must cancel").is_cancelled());

    let next_command = timeout(DEADLOCK_GUARD, receiver.recv())
        .await
        .expect("receiver should close promptly");
    assert!(
        next_command.is_none(),
        "aborted task must release sender without forwarding"
    );
}

#[rstest]
#[case::mask_only(CapabilityPolicy::MaskOnly)]
#[case::mask_and_deny(CapabilityPolicy::MaskAndDeny)]
#[tokio::test]
async fn output_loop_shutdown_racing_first_frame_buffering_terminates(
    #[case] policy: CapabilityPolicy,
) {
    let (first, _second, _tail) = initialize_parts();
    let (reader, reader_handle) = ScriptedReader::new(vec![ScriptedStep::Data(first)]);
    let output_frame = jsonrpc_frame(Some(&serde_json::json!(1)), "session/new", b"\n")
        .expect("output frame should serialize");
    let chunk = LogOutput::StdOut {
        message: output_frame.clone().into(),
    };
    let checkpoint = reader_handle.checkpoint_owned();
    let output = stream::once(async move {
        timeout(DEADLOCK_GUARD, checkpoint.notified())
            .await
            .expect("stdin task should reach its stall checkpoint before output completes");
        Ok::<LogOutput, BollardError>(chunk)
    });
    let session = run_policy_session_async("race-sandbox", policy, reader, output);
    let run = timeout(DEADLOCK_GUARD, session)
        .await
        .expect("session must not deadlock")
        .expect("session harness should build");

    assert_eq!(run.host_stdout, output_frame);
    assert_exec_failed_message(&run.result, SESSION_TIMEOUT_ERROR);
    assert_eq!(run.container_input.bytes(), Vec::<u8>::new());
    assert!(
        wait_for_writer_drop(&run.container_input).await,
        "aborted stdin or sink task must drop the container input writer"
    );
}

#[rstest]
#[case::mask_only(CapabilityPolicy::MaskOnly)]
#[case::mask_and_deny(CapabilityPolicy::MaskAndDeny)]
#[tokio::test]
async fn stdin_read_error_surfaces_to_session_caller(#[case] policy: CapabilityPolicy) {
    let (reader, _reader_handle) = ScriptedReader::new(error_script(ErrorPosition::AfterOneChunk));
    let output = stream::empty::<Result<LogOutput, BollardError>>();
    let session = run_policy_session_async("error-sandbox", policy, reader, output);
    let run = timeout(DEADLOCK_GUARD, session)
        .await
        .expect("session must not hang")
        .expect("session harness should build");

    assert_exec_failed_message(&run.result, "failed forwarding stdin to exec input:");
    assert_exec_failed_message(&run.result, INJECTED_ERROR);
    assert_eq!(run.container_input.bytes(), Vec::<u8>::new());
    assert_eq!(run.host_stdout, Vec::<u8>::new());
    assert!(wait_for_writer_drop(&run.container_input).await);
}

#[tokio::test]
async fn aborting_one_forwarding_task_does_not_affect_concurrent_session() {
    let (first, second, tail) = initialize_parts();
    let partial_a = first.clone();
    let mut partial_b = first;
    partial_b.extend_from_slice(&second);

    let (reader_a, reader_a_handle) = ScriptedReader::new(vec![ScriptedStep::Data(partial_a)]);
    let (writer_a, probe_a) = AdversarialWriter::boxed(WriterMode::Accepting);
    let task_a = tokio::spawn(forward_host_stdin_to_exec_async(
        reader_a,
        writer_a,
        true,
        String::from(TEST_CONTAINER_ID),
    ));

    let (mut host_writer_b, host_reader_b) = tokio::io::duplex(STDIN_BUFFER_CAPACITY + 1024);
    host_writer_b
        .write_all(&partial_b)
        .await
        .expect("partial b write");
    let (observed_b, checkpoint_b) = ObservedReader::new(host_reader_b);
    let (writer_b, probe_b) = AdversarialWriter::boxed(WriterMode::Accepting);
    let task_b = tokio::spawn(forward_host_stdin_to_exec_async(
        observed_b,
        writer_b,
        true,
        String::from(TEST_CONTAINER_ID),
    ));

    timeout(DEADLOCK_GUARD, reader_a_handle.checkpoint().notified())
        .await
        .expect("task a should reach stall checkpoint");
    timeout(DEADLOCK_GUARD, checkpoint_b.notified())
        .await
        .expect("task b should buffer its partial frame before task a is aborted");
    task_a.abort();
    let joined_a = timeout(DEADLOCK_GUARD, task_a)
        .await
        .expect("task a should join");
    assert!(
        joined_a
            .expect_err("task a abort must cancel")
            .is_cancelled()
    );

    let trailing = b"{\"jsonrpc\":\"2.0\",\"method\":\"session/new\"}\n".to_vec();
    let mut rest_b = tail;
    rest_b.extend_from_slice(&trailing);
    host_writer_b
        .write_all(&rest_b)
        .await
        .expect("rest b write");
    drop(host_writer_b);
    timeout(DEADLOCK_GUARD, task_b)
        .await
        .expect("task b should not hang")
        .expect("task b must not panic")
        .expect("task b should forward successfully");

    let mut expected_b = mask_acp_initialize_frame(&initialize_bytes()).bytes;
    expected_b.extend_from_slice(&trailing);
    assert_eq!(probe_b.bytes(), expected_b);
    assert!(probe_b.shutdown_observed());
    assert!(
        probe_a.bytes().is_empty(),
        "aborted task must write nothing"
    );
    assert!(!probe_a.shutdown_observed());
    assert!(probe_a.dropped());
}

#[tokio::test]
async fn spawned_direct_task_reports_broken_pipe_in_join_result() {
    let (mut host_writer, host_reader) = tokio::io::duplex(DUPLEX_CAPACITY);
    let (first, second, tail) = initialize_parts();
    let mut prefix = first;
    prefix.extend_from_slice(&second);
    host_writer.write_all(&prefix).await.expect("prefix write");
    let (container_input, probe) = AdversarialWriter::boxed(WriterMode::Accepting);
    let (observed_reader, checkpoint) = ObservedReader::new(host_reader);
    let task = tokio::spawn(forward_host_stdin_to_exec_async(
        observed_reader,
        container_input,
        true,
        String::from(TEST_CONTAINER_ID),
    ));
    timeout(DEADLOCK_GUARD, checkpoint.notified())
        .await
        .expect("task should buffer its partial frame before the writer closes");

    probe.close();
    host_writer.write_all(&tail).await.expect("tail write");
    let joined = timeout(DEADLOCK_GUARD, task)
        .await
        .expect("spawned task must not hang")
        .expect("task must not panic");
    let error = joined.expect_err("closed input must fail");
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(probe.bytes(), Vec::<u8>::new());
    assert!(!probe.shutdown_observed());
}
