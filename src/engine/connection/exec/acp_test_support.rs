//! Shared test doubles and frame builders for the ACP test modules.
//!
//! Consolidates the recording writer used to capture host or container
//! output in tests, together with the newline-terminated JSON-RPC frame
//! builder, so the individual ACP test modules do not duplicate them.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use bollard::container::LogOutput;
use futures_util::stream;
use proptest::prelude::*;
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};

use super::acp_helpers::{ACP_FILE_SYSTEM_CAPABILITY, ACP_TERMINAL_CAPABILITY};
use super::protocol::{
    ProtocolProxyIo, ProtocolSessionOptions, run_protocol_session_with_io_async,
};
use super::session::CapabilityPolicy;
use super::{ExecMode, ExecRequest};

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

/// Serialize a padded ACP `initialize` frame with blocked capabilities.
pub(super) fn padded_initialize_frame(
    other_capabilities: &Map<String, Value>,
    padding_len: usize,
    line_ending: &[u8],
) -> Result<Vec<u8>, serde_json::Error> {
    let mut capabilities = other_capabilities.clone();
    capabilities.insert(String::from(ACP_TERMINAL_CAPABILITY), Value::Bool(true));
    capabilities.insert(
        String::from(ACP_FILE_SYSTEM_CAPABILITY),
        serde_json::json!({ "readTextFile": true, "writeTextFile": true }),
    );
    let padding = "a".repeat(padding_len);
    let message = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": Value::Object(capabilities),
            "padding": padding,
        }
    });
    let mut frame = serde_json::to_vec(&message)?;
    frame.extend_from_slice(line_ending);
    Ok(frame)
}

/// Build a padded initialize frame whose serialized length equals `target_len`.
pub(super) fn build_padded_frame_with_length(
    other_capabilities: &Map<String, Value>,
    target_len: usize,
    line_ending: &[u8],
) -> Result<Vec<u8>, TestCaseError> {
    let base = padded_initialize_frame(other_capabilities, 0, line_ending)
        .map_err(|error| TestCaseError::fail(error.to_string()))?;
    let padding_len = target_len.checked_sub(base.len()).ok_or_else(|| {
        TestCaseError::fail(format!(
            "base frame of {} bytes exceeds target length {}",
            base.len(),
            target_len
        ))
    })?;
    let frame = padded_initialize_frame(other_capabilities, padding_len, line_ending)
        .map_err(|error| TestCaseError::fail(error.to_string()))?;
    prop_assert_eq!(
        frame.len(),
        target_len,
        "padded initialize frame should reach the requested length"
    );
    Ok(frame)
}

/// `AsyncRead` source that hands out input bytes in a cycling chunk schedule.
///
/// Each `poll_read` yields at most the next scheduled chunk size, clamped to
/// one for zero-sized entries and to the destination capacity. The schedule
/// controls the read lengths observed by a `BufReader`, not the duplex write
/// boundaries used elsewhere in the test harness.
pub(super) struct ChunkedReader {
    input: Vec<u8>,
    cursor: usize,
    chunk_sizes: Vec<usize>,
    next_chunk: usize,
}

impl ChunkedReader {
    /// Create a reader over `input` that cycles through `chunk_sizes`.
    pub(super) fn new(input: impl Into<Vec<u8>>, chunk_sizes: impl Into<Vec<usize>>) -> Self {
        let mut schedule = chunk_sizes.into();
        if schedule.is_empty() {
            schedule.push(usize::MAX);
        }
        Self {
            input: input.into(),
            cursor: 0,
            chunk_sizes: schedule,
            next_chunk: 0,
        }
    }

    /// Return the next scheduled chunk size, cycling past the end.
    fn next_chunk_size(&mut self) -> usize {
        let size = self
            .chunk_sizes
            .get(self.next_chunk)
            .copied()
            .unwrap_or(1)
            .max(1);
        self.next_chunk = self.next_chunk.saturating_add(1);
        if self.next_chunk >= self.chunk_sizes.len() {
            self.next_chunk = 0;
        }
        size
    }
}

impl AsyncRead for ChunkedReader {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let remaining = this.input.len().saturating_sub(this.cursor);
        if remaining == 0 || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        let chunk_size = this.next_chunk_size();
        let len = chunk_size.min(remaining).min(buf.remaining());
        let end = this.cursor.saturating_add(len);
        let Some(bytes) = this.input.get(this.cursor..end) else {
            return Poll::Ready(Err(io::Error::other(
                "chunked reader slice exceeded available input",
            )));
        };
        buf.put_slice(bytes);
        this.cursor = end;
        Poll::Ready(Ok(()))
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

    let output = stream::iter([Ok(LogOutput::StdOut {
        message: output_frame.to_vec().into(),
    })]);
    let stdio = ProtocolProxyIo::new(host_stdin, host_stdout, host_stderr)
        .with_options(ProtocolSessionOptions::new().with_capability_policy(policy));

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
