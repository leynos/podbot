//! Cancellation, IO-failure, and shutdown-race tests for ACP first-frame buffering.

use std::io;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use rstest::{fixture, rstest};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream};
use tokio::time::timeout;

use super::*;
use crate::engine::connection::exec::acp_test_support::{
    AdversarialWriter, ScriptedReader, ScriptedStep, WriterMode, WriterProbe, poll_once,
};
use crate::error::{ContainerError, PodbotError};

const DEADLOCK_GUARD: Duration = Duration::from_secs(5);
const INJECTED_ERROR: &str = "injected stdin failure";
const DUPLEX_CAPACITY: usize = STDIN_BUFFER_CAPACITY + 1024;
// Ensure the size-cap payload fits the duplex so preloading it cannot block
// before the reader is polled.
const _: () = assert!(MAX_FIRST_FRAME_BYTES <= DUPLEX_CAPACITY);
const SESSION_TIMEOUT_ERROR: &str =
    "stdin forwarding did not complete before protocol session shutdown";

#[derive(Clone, Copy, Debug)]
enum PartialScript {
    Empty,
    OneChunk,
    TwoChunks,
}

#[derive(Clone, Copy, Debug)]
enum ErrorPosition {
    FirstRead,
    AfterOneChunk,
    AfterTwoChunks,
}

#[derive(Clone, Copy, Debug)]
enum WriteExit {
    Newline,
    EofBeforeNewline,
    SizeCap,
}

fn initialize_bytes() -> Vec<u8> {
    initialize_frame("\n").expect("initialize frame should serialize")
}

/// Forward the first ACP frame using the shared test container identifier.
async fn forward_initial<R>(
    buffered_stdin: &mut BufReader<R>,
    container_input: &mut Pin<Box<dyn AsyncWrite + Send>>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
{
    forward_initial_acp_frame_async(buffered_stdin, container_input, TEST_CONTAINER_ID).await
}

/// Splits a full initialize frame into two newline-free prefixes and a tail
/// that still contains the terminating newline.
fn initialize_parts() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut remainder = initialize_bytes();
    let tail = remainder.split_off(24);
    let second = remainder.split_off(12);
    (remainder, second, tail)
}

fn partial_chunks(script: PartialScript) -> Vec<Vec<u8>> {
    let (first, second, _tail) = initialize_parts();
    match script {
        PartialScript::Empty => Vec::new(),
        PartialScript::OneChunk => vec![first],
        PartialScript::TwoChunks => vec![first, second],
    }
}

fn partial_script_steps(script: PartialScript) -> Vec<ScriptedStep> {
    partial_chunks(script)
        .into_iter()
        .map(ScriptedStep::Data)
        .collect()
}

fn error_script(position: ErrorPosition) -> Vec<ScriptedStep> {
    let (first, second, _tail) = initialize_parts();
    let error = ScriptedStep::Error(io::ErrorKind::ConnectionReset, INJECTED_ERROR);
    match position {
        ErrorPosition::FirstRead => vec![error],
        ErrorPosition::AfterOneChunk => vec![ScriptedStep::Data(first), error],
        ErrorPosition::AfterTwoChunks => {
            vec![ScriptedStep::Data(first), ScriptedStep::Data(second), error]
        }
    }
}

fn assert_exec_failed_message(result: &Result<(), PodbotError>, expected: &str) {
    match result {
        Err(PodbotError::Container(ContainerError::ExecFailed { message, .. }))
            if message.contains(expected) => {}
        other => panic!("expected exec failure containing '{expected}', got {other:?}"),
    }
}

struct BufferedStdinHarness {
    host_writer: DuplexStream,
    buffered_stdin: BufReader<DuplexStream>,
    container_input: Pin<Box<dyn AsyncWrite + Send>>,
    probe: WriterProbe,
}

impl BufferedStdinHarness {
    fn new(mode: WriterMode) -> Self {
        let (host_writer, host_reader) = tokio::io::duplex(DUPLEX_CAPACITY);
        let buffered_stdin = BufReader::with_capacity(STDIN_BUFFER_CAPACITY, host_reader);
        let (container_input, probe) = AdversarialWriter::boxed(mode);
        Self {
            host_writer,
            buffered_stdin,
            container_input,
            probe,
        }
    }
}

#[fixture]
fn buffered_stdin_harness() -> BufferedStdinHarness {
    BufferedStdinHarness::new(WriterMode::Accepting)
}

#[rstest]
#[tokio::test]
async fn cancellation_at_first_fill_buf_preserves_reader_for_next_frame(
    buffered_stdin_harness: BufferedStdinHarness,
) {
    let BufferedStdinHarness {
        mut host_writer,
        mut buffered_stdin,
        mut container_input,
        probe,
    } = buffered_stdin_harness;
    {
        let mut future = std::pin::pin!(forward_initial(&mut buffered_stdin, &mut container_input));
        assert!(matches!(poll_once(future.as_mut()).await, Poll::Pending));
    }

    assert!(
        probe.bytes().is_empty(),
        "cancelled read must write nothing"
    );
    assert!(!probe.shutdown_observed());
    assert!(!probe.dropped());

    let initialize = initialize_bytes();
    let trailing = b"{\"jsonrpc\":\"2.0\",\"method\":\"session/new\"}\n".to_vec();
    let mut input = initialize.clone();
    input.extend_from_slice(&trailing);
    host_writer.write_all(&input).await.expect("stdin write");
    drop(host_writer);

    timeout(
        DEADLOCK_GUARD,
        forward_initial(&mut buffered_stdin, &mut container_input),
    )
    .await
    .expect("reused helper must complete")
    .expect("reused helper must succeed");

    assert_eq!(
        probe.bytes(),
        mask_acp_initialize_frame(&initialize, TEST_CONTAINER_ID)
    );
    let mut remainder = Vec::new();
    timeout(DEADLOCK_GUARD, buffered_stdin.read_to_end(&mut remainder))
        .await
        .expect("remaining bytes should be readable")
        .expect("remaining bytes read should succeed");
    assert_eq!(remainder, trailing);
}

#[rstest]
#[case::after_one_chunk(PartialScript::OneChunk)]
#[case::after_two_chunks(PartialScript::TwoChunks)]
#[tokio::test]
async fn cancellation_after_partial_chunks_writes_nothing_and_drops_prefix(
    #[case] script: PartialScript,
    buffered_stdin_harness: BufferedStdinHarness,
) {
    let BufferedStdinHarness {
        mut host_writer,
        mut buffered_stdin,
        mut container_input,
        probe,
    } = buffered_stdin_harness;
    {
        let mut future = std::pin::pin!(forward_initial(&mut buffered_stdin, &mut container_input));
        for chunk in partial_chunks(script) {
            host_writer.write_all(&chunk).await.expect("chunk write");
            assert!(matches!(poll_once(future.as_mut()).await, Poll::Pending));
        }
    }

    assert!(
        probe.bytes().is_empty(),
        "cancelled partial frame must not be written"
    );
    assert!(!probe.shutdown_observed());
    // Characterized contract: the consumed partial prefix is not recoverable
    // after cancellation because `consume` ran before the `.await` suspension.
    assert_eq!(
        buffered_stdin.buffer().len(),
        0,
        "consumed prefix must not remain buffered"
    );
}

#[rstest]
#[case::newline(WriteExit::Newline)]
#[case::eof_before_newline(WriteExit::EofBeforeNewline)]
#[case::size_cap(WriteExit::SizeCap)]
#[tokio::test]
async fn cancellation_at_write_all_leaves_writer_untouched(#[case] exit: WriteExit) {
    let BufferedStdinHarness {
        mut host_writer,
        mut buffered_stdin,
        mut container_input,
        probe,
    } = BufferedStdinHarness::new(WriterMode::Pending);
    let trailing = b"trailing-after-frame\n".to_vec();
    match exit {
        WriteExit::Newline => {
            let mut input = initialize_bytes();
            input.extend_from_slice(&trailing);
            host_writer.write_all(&input).await.expect("newline input");
        }
        WriteExit::EofBeforeNewline => {
            let (first, second, _tail) = initialize_parts();
            let mut input = first;
            input.extend_from_slice(&second);
            host_writer.write_all(&input).await.expect("partial input");
            host_writer.shutdown().await.expect("stdin eof");
        }
        WriteExit::SizeCap => {
            let input = vec![b'x'; MAX_FIRST_FRAME_BYTES];
            host_writer
                .write_all(&input)
                .await
                .expect("oversized input");
        }
    }

    {
        let mut future = std::pin::pin!(forward_initial(&mut buffered_stdin, &mut container_input));
        assert!(matches!(
            timeout(DEADLOCK_GUARD, poll_once(future.as_mut()))
                .await
                .expect("poll should not hang"),
            Poll::Pending
        ));
    }
    assert!(probe.poll_write_count() >= 1, "write_all must be polled");
    drop(host_writer);

    assert_eq!(probe.bytes(), Vec::<u8>::new());
    assert!(!probe.shutdown_observed());
    if matches!(exit, WriteExit::Newline) {
        let mut remainder = Vec::new();
        timeout(DEADLOCK_GUARD, buffered_stdin.read_to_end(&mut remainder))
            .await
            .expect("trailing bytes should be readable")
            .expect("trailing bytes read should succeed");
        assert_eq!(remainder, trailing);
    }
}

/// Characterization: a writer that accepts a prefix before suspending leaves
/// those bytes in container input when `write_all` is cancelled.
#[tokio::test]
async fn cancellation_after_short_write_leaves_accepted_prefix() {
    const ACCEPTED_PREFIX: usize = 8;
    let BufferedStdinHarness {
        mut host_writer,
        mut buffered_stdin,
        mut container_input,
        probe,
    } = BufferedStdinHarness::new(WriterMode::PrefixThenPending(ACCEPTED_PREFIX));
    let input = initialize_bytes();
    host_writer.write_all(&input).await.expect("stdin write");
    let expected = mask_acp_initialize_frame(&input, TEST_CONTAINER_ID);
    {
        let mut future = std::pin::pin!(forward_initial(&mut buffered_stdin, &mut container_input));
        assert!(matches!(
            timeout(DEADLOCK_GUARD, poll_once(future.as_mut()))
                .await
                .expect("poll should not hang"),
            Poll::Pending
        ));
    }
    let expected_prefix = expected
        .get(..ACCEPTED_PREFIX)
        .expect("masked frame longer than prefix");
    assert_eq!(
        probe.bytes(),
        expected_prefix,
        "accepted prefix remains written after cancellation"
    );
    assert!(
        probe.poll_write_count() >= 2,
        "write_all must poll past the accepted prefix"
    );
    assert!(!probe.shutdown_observed());
}

#[rstest]
#[case::first_read(ErrorPosition::FirstRead)]
#[case::after_one_chunk(ErrorPosition::AfterOneChunk)]
#[case::after_two_chunks(ErrorPosition::AfterTwoChunks)]
#[tokio::test]
async fn stdin_error_at_helper_preserves_kind_and_writes_nothing(#[case] position: ErrorPosition) {
    let (reader, _reader_handle) = ScriptedReader::new(error_script(position));
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(STDIN_BUFFER_CAPACITY, reader);
    let (mut container_input, probe) = AdversarialWriter::boxed(WriterMode::Accepting);

    let error = timeout(
        DEADLOCK_GUARD,
        forward_initial(&mut buffered_stdin, &mut container_input),
    )
    .await
    .expect("helper must not hang")
    .expect_err("injected stdin failure must propagate");

    assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    assert!(error.to_string().contains(INJECTED_ERROR));
    assert!(probe.bytes().is_empty(), "failed read must write nothing");
    assert!(!probe.shutdown_observed());
}

#[rstest]
#[case::first_read(ErrorPosition::FirstRead)]
#[case::after_one_chunk(ErrorPosition::AfterOneChunk)]
#[case::after_two_chunks(ErrorPosition::AfterTwoChunks)]
#[tokio::test]
async fn stdin_error_through_direct_forwarding_propagates_without_shutdown(
    #[case] position: ErrorPosition,
) {
    let (reader, _reader_handle) = ScriptedReader::new(error_script(position));
    let (container_input, probe) = AdversarialWriter::boxed(WriterMode::Accepting);
    let container_id = String::from(TEST_CONTAINER_ID);

    let error = timeout(
        DEADLOCK_GUARD,
        forward_host_stdin_to_exec_async(reader, container_input, true, container_id),
    )
    .await
    .expect("direct forwarding must not hang")
    .expect_err("injected stdin failure must propagate");

    assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    assert!(error.to_string().contains(INJECTED_ERROR));
    assert_eq!(probe.bytes(), Vec::<u8>::new());
    assert!(
        !probe.shutdown_observed(),
        "error must skip flush and shutdown"
    );
}

#[rstest]
#[tokio::test]
async fn closing_container_input_while_buffering_propagates_broken_pipe(
    buffered_stdin_harness: BufferedStdinHarness,
) {
    let BufferedStdinHarness {
        mut host_writer,
        mut buffered_stdin,
        mut container_input,
        probe,
    } = buffered_stdin_harness;
    let (first, second, tail) = initialize_parts();
    let mut prefix = first;
    prefix.extend_from_slice(&second);
    host_writer.write_all(&prefix).await.expect("prefix write");
    let mut future = std::pin::pin!(forward_initial(&mut buffered_stdin, &mut container_input));
    assert!(matches!(poll_once(future.as_mut()).await, Poll::Pending));

    probe.close();
    host_writer.write_all(&tail).await.expect("tail write");
    let error = timeout(DEADLOCK_GUARD, future)
        .await
        .expect("closed input must not deadlock")
        .expect_err("closed input must fail");
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(probe.bytes(), Vec::<u8>::new());
    assert!(!probe.shutdown_observed());
}

#[path = "protocol_acp_cancellation_task_tests.rs"]
mod task_tests;
