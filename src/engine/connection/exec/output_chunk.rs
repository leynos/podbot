//! Writing one daemon exec chunk to its host stream.
//!
//! Split from `attached` so the module stays within the line limit. The write
//! races the session's cancellation token: a host stdout that stops draining
//! (a full pipe, or a reader that never reads) must not hold the session open
//! after the caller has asked it to stop.

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use tokio::io::AsyncWriteExt;

use super::cancel::CancelToken;
use super::exec_failed;
use crate::error::PodbotError;

/// What a chunk write produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChunkWrite {
    /// The chunk was written; the session should continue.
    Written,
    /// The daemon stream ended; the session should stop cleanly.
    EndOfStream,
    /// Cancellation fired while waiting on the host stream; the session should
    /// stop without reporting an error.
    Cancelled,
}

/// The host streams an attached session writes its daemon output to.
///
/// Gathered into one value so the chunk write takes a single stream argument
/// rather than two, keeping its signature within Clippy's argument budget.
pub(super) struct HostStreams<'a, Stdout, Stderr> {
    /// Where stdout, console, and echoed stdin records go.
    pub(super) stdout: &'a mut Stdout,
    /// Where stderr records go.
    pub(super) stderr: &'a mut Stderr,
}

/// Write and flush one daemon chunk to its corresponding host stream.
///
/// The write is raced against `cancel`, so a blocked host stream cannot hold
/// the session after the caller cancels. For example, EOF yields
/// [`ChunkWrite::EndOfStream`] and stderr records stay on host stderr.
pub(super) async fn write_exec_output_chunk<Stdout, Stderr>(
    container_id: &str,
    maybe_chunk: Option<Result<LogOutput, BollardError>>,
    streams: HostStreams<'_, Stdout, Stderr>,
    cancel: Option<&CancelToken>,
) -> Result<ChunkWrite, PodbotError>
where
    Stdout: tokio::io::AsyncWrite + Unpin,
    Stderr: tokio::io::AsyncWrite + Unpin,
{
    let Some(chunk_result) = maybe_chunk else {
        return Ok(ChunkWrite::EndOfStream);
    };
    let chunk = chunk_result
        .map_err(|error| exec_failed(container_id, format!("exec stream failed: {error}")))?;

    // One write future, chosen by destination; each arm reports which stream
    // the diagnostic should name.
    let writing = write_chunk_to_host(container_id, chunk, streams);
    let Some(token) = cancel else {
        return writing.await.map(|()| ChunkWrite::Written);
    };
    tokio::select! {
        biased;
        () = token.cancelled() => Ok(ChunkWrite::Cancelled),
        written = writing => written.map(|()| ChunkWrite::Written),
    }
}

/// Write and flush one chunk to the host stream its daemon destination names.
async fn write_chunk_to_host<Stdout, Stderr>(
    container_id: &str,
    chunk: LogOutput,
    streams: HostStreams<'_, Stdout, Stderr>,
) -> Result<(), PodbotError>
where
    Stdout: tokio::io::AsyncWrite + Unpin,
    Stderr: tokio::io::AsyncWrite + Unpin,
{
    match chunk {
        LogOutput::StdErr { message } => {
            write_and_flush(container_id, streams.stderr, message.as_ref(), "stderr").await
        }
        LogOutput::StdOut { message }
        | LogOutput::Console { message }
        | LogOutput::StdIn { message } => {
            // Route StdIn records to stdout to preserve attached-session echo
            // behaviour for interactive terminal use.
            write_and_flush(container_id, streams.stdout, message.as_ref(), "stdout").await
        }
    }
}

/// Write `bytes` to `stream` and flush it, naming `stream_name` on failure.
async fn write_and_flush<W>(
    container_id: &str,
    stream: &mut W,
    bytes: &[u8],
    stream_name: &str,
) -> Result<(), PodbotError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    stream.write_all(bytes).await.map_err(|error| {
        exec_failed(
            container_id,
            format!("failed writing {stream_name} output: {error}"),
        )
    })?;
    stream.flush().await.map_err(|error| {
        exec_failed(
            container_id,
            format!("failed flushing {stream_name} output: {error}"),
        )
    })
}
