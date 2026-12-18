//! Shared test doubles and frame builders for the ACP test modules.
//!
//! Consolidates the recording writer used to capture host or container
//! output in tests, the newline-terminated JSON-RPC frame builder and the
//! scoped tracing and metrics capture helpers, so the individual ACP test
//! modules do not duplicate them.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use futures_util::{Stream, stream};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream};

use super::protocol::{
    ProtocolProxyIo, ProtocolSessionOptions, run_protocol_session_with_io_async,
};
use super::session::{CapabilityPolicy, ExecSessionOptions, protocol_session_options};
use super::{ExecMode, ExecRequest};
use crate::error::PodbotError;

/// Container identifier used by ACP masking and observability tests so
/// structured log assertions can recognize the field value.
pub(super) const TEST_CONTAINER_ID: &str = "acp-masking-test-container";

/// Recording writer that captures every byte written to it and tracks
/// whether `poll_shutdown` was observed.
///
/// Clones share the same underlying buffers, so a test can clone the
/// writer before moving it into the code under test and query the clone
/// afterwards.
#[derive(Clone, Default)]
pub(super) struct RecordingWriter {
    bytes: Arc<Mutex<Vec<u8>>>,
    shutdown_called: Arc<Mutex<bool>>,
}

impl RecordingWriter {
    /// Create a fresh recorder with empty buffers.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Return a copy of the bytes captured so far.
    pub(super) fn snapshot(&self) -> Vec<u8> {
        self.bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Return `true` when `poll_shutdown` has been called on any clone.
    pub(super) fn shutdown_observed(&self) -> bool {
        *self
            .shutdown_called
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl AsyncWrite for RecordingWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        *self
            .shutdown_called
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
        Poll::Ready(Ok(()))
    }
}

/// Build a serialized JSON-RPC 2.0 frame terminated by `line_ending`.
///
/// Pass `id = Some(…)` for requests and `id = None` for notifications.
pub(super) fn jsonrpc_frame(
    id: Option<&Value>,
    method: &str,
    line_ending: &[u8],
) -> Result<Vec<u8>, serde_json::Error> {
    let payload = id.map_or_else(
        || {
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": {},
            })
        },
        |request_id| {
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "method": method,
                "params": {},
            })
        },
    );
    let mut bytes = serde_json::to_vec(&payload)?;
    bytes.extend_from_slice(line_ending);
    Ok(bytes)
}

/// Build a host-stdin duplex stream pre-loaded with `bytes` and closed at EOF.
pub(super) async fn build_host_stdin(bytes: &[u8]) -> io::Result<DuplexStream> {
    let capacity = bytes.len().max(1);
    let (mut writer, reader) = tokio::io::duplex(capacity);
    writer.write_all(bytes).await?;
    drop(writer);
    Ok(reader)
}

/// Byte streams captured while driving a protocol session under a policy.
pub(super) struct CapturedSessionIo {
    pub(super) host_stdout: Vec<u8>,
    pub(super) container_stdin: Vec<u8>,
}

/// Drives one protocol session under `policy`, feeding `host_stdin_bytes` from
/// the host and a single `output_frame` chunk from the daemon.
///
/// Host stdout and container stdin are captured for assertions; host stderr is
/// wired to a discarding recorder because no scenario inspects it. Set-up and
/// session failures surface as `io::Error`; the helper never panics.
pub(super) fn run_policy_session(
    container_id: &str,
    policy: CapabilityPolicy,
    host_stdin_bytes: &[u8],
    output_frame: &[u8],
) -> io::Result<CapturedSessionIo> {
    let options = ExecSessionOptions::new().with_capability_policy(policy);
    run_session_with_options(container_id, options, host_stdin_bytes, output_frame)
}

/// Drives one protocol session from `ExecSessionOptions`.
///
/// Converts the options through the production
/// [`protocol_session_options`] seam so tests exercise the same option wiring
/// as live sessions.
///
/// # Parameters
///
/// - `container_id`: identifier reported by the protocol proxy's error and log
///   context.
/// - `options`: exec-session options converted into protocol-session options.
/// - `host_stdin_bytes`: bytes fed through a closed duplex host stdin; an
///   empty slice simulates EOF immediately.
/// - `output_frame`: daemon stdout frame chunk; an empty slice supplies no
///   daemon output.
///
/// # Returns
///
/// The host-stdout and container-stdin bytes written during the session.
///
/// # Errors
///
/// Propagates runtime construction, request validation, host-stdin setup, and
/// protocol-session failures as `io::Error`.
pub(super) fn run_session_with_options(
    container_id: &str,
    options: ExecSessionOptions,
    host_stdin_bytes: &[u8],
    output_frame: &[u8],
) -> io::Result<CapturedSessionIo> {
    let runtime = tokio::runtime::Runtime::new()?;
    let request = ExecRequest::new(
        container_id,
        vec![String::from("codex"), String::from("app-server")],
        ExecMode::Protocol,
    )
    .map_err(io::Error::other)?;
    let host_stdin = runtime.block_on(build_host_stdin(host_stdin_bytes))?;

    let host_stdout = RecordingWriter::new();
    let host_stdout_recorder = host_stdout.clone();
    let host_stderr = RecordingWriter::new();
    let container_input = RecordingWriter::new();
    let container_stdin_recorder = container_input.clone();

    let output_chunks = if output_frame.is_empty() {
        Vec::new()
    } else {
        vec![Ok(LogOutput::StdOut {
            message: output_frame.to_vec().into(),
        })]
    };
    let output = stream::iter(output_chunks);
    let stdio = ProtocolProxyIo::new(host_stdin, host_stdout, host_stderr)
        .with_options(protocol_session_options(options));

    runtime
        .block_on(run_protocol_session_with_io_async(
            &request,
            Box::pin(output),
            Box::pin(container_input),
            stdio,
        ))
        .map_err(io::Error::other)?;

    Ok(CapturedSessionIo {
        host_stdout: host_stdout_recorder.snapshot(),
        container_stdin: container_stdin_recorder.snapshot(),
    })
}

/// Result of running one protocol session with an injected host-stdin reader.
pub(super) struct CapturedSessionRun {
    /// Session outcome returned by the protocol coordinator.
    pub(super) result: Result<(), PodbotError>,
    /// Host stdout bytes captured during the session.
    pub(super) host_stdout: Vec<u8>,
    /// Probe observing the accepting container-input writer.
    pub(super) container_input: WriterProbe,
}

/// Drives one protocol session under `policy` using `host_stdin` and
/// `output`, returning the session outcome and captured IO probes.
///
/// The accepting container-input writer is owned by the session and observed
/// through the returned probe, so callers can verify bytes and eventual drop.
pub(super) async fn run_policy_session_async<HostStdin, Output>(
    container_id: &str,
    policy: CapabilityPolicy,
    host_stdin: HostStdin,
    output: Output,
) -> io::Result<CapturedSessionRun>
where
    HostStdin: AsyncRead + Send + Unpin + 'static,
    Output: Stream<Item = Result<LogOutput, BollardError>> + Send + 'static,
{
    let request = ExecRequest::new(
        container_id,
        vec![String::from("codex"), String::from("app-server")],
        ExecMode::Protocol,
    )
    .map_err(io::Error::other)?;
    let host_stdout = RecordingWriter::new();
    let host_stdout_recorder = host_stdout.clone();
    let host_stderr = RecordingWriter::new();
    let (container_input, container_input_probe) = AdversarialWriter::boxed(WriterMode::Accepting);
    let pinned_output = Box::pin(output);
    let stdio = ProtocolProxyIo::new(host_stdin, host_stdout, host_stderr)
        .with_options(ProtocolSessionOptions::new().with_capability_policy(policy));

    let result =
        run_protocol_session_with_io_async(&request, pinned_output, container_input, stdio).await;

    Ok(CapturedSessionRun {
        result,
        host_stdout: host_stdout_recorder.snapshot(),
        container_input: container_input_probe,
    })
}

#[path = "acp_adversarial_support.rs"]
mod adversarial_support;

#[path = "acp_observability_support.rs"]
mod observability_support;

pub(super) use self::observability_support::{
    SharedLogBuffer, assert_event_fields, assert_no_payload, assert_span_fields,
    debug_tracing_dispatch, with_debug_tracing, with_recorded_metrics,
};

pub(super) use self::adversarial_support::{
    AdversarialWriter, ObservedReader, ScriptedReader, ScriptedStep, WriterMode, WriterProbe,
    poll_once, wait_for_writer_drop,
};
