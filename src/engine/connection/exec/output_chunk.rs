//! Writing one daemon exec chunk to its host stream.
//!
//! Split from `attached` so the module stays within the line limit; the logic
//! is unchanged.

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use tokio::io::AsyncWriteExt;

use super::exec_failed;
use crate::error::PodbotError;

/// Write and flush one daemon chunk to its corresponding host stream.
/// For example, EOF yields `Ok(false)` and stderr records stay on host stderr.
pub(super) async fn write_exec_output_chunk(
    container_id: &str,
    maybe_chunk: Option<Result<LogOutput, BollardError>>,
    stdout: &mut tokio::io::Stdout,
    stderr: &mut tokio::io::Stderr,
) -> Result<bool, PodbotError> {
    let Some(chunk_result) = maybe_chunk else {
        return Ok(false);
    };
    let chunk = chunk_result
        .map_err(|error| exec_failed(container_id, format!("exec stream failed: {error}")))?;

    match chunk {
        LogOutput::StdErr { message } => {
            stderr.write_all(message.as_ref()).await.map_err(|error| {
                exec_failed(
                    container_id,
                    format!("failed writing stderr output: {error}"),
                )
            })?;
            stderr.flush().await.map_err(|error| {
                exec_failed(
                    container_id,
                    format!("failed flushing stderr output: {error}"),
                )
            })?;
        }
        LogOutput::StdOut { message }
        | LogOutput::Console { message }
        | LogOutput::StdIn { message } => {
            // Route StdIn records to stdout to preserve attached-session echo
            // behaviour for interactive terminal use.
            stdout.write_all(message.as_ref()).await.map_err(|error| {
                exec_failed(
                    container_id,
                    format!("failed writing stdout output: {error}"),
                )
            })?;
            stdout.flush().await.map_err(|error| {
                exec_failed(
                    container_id,
                    format!("failed flushing stdout output: {error}"),
                )
            })?;
        }
    }

    Ok(true)
}
