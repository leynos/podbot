//! Attached exec-session stream and IO forwarding helpers.

use std::io;
use std::pin::Pin;
use std::time::Duration;

use bollard::container::LogOutput;
use bollard::errors::Error as BollardError;
use futures_util::{FutureExt, Stream, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::task::JoinHandle;
use tokio::time::sleep;

use super::attached_resize::initialize_resize_handling_async;
use super::cancel::CancelToken;
use super::helpers::spawn_stdin_forwarding_task;
use super::host_io::default_host_stdin;
#[cfg(unix)]
use super::terminal::wait_for_sigwinch;
use super::terminal::{TerminalSizeProvider, resize_exec_to_current_terminal_async};
use super::{ContainerExecClient, EXEC_INSPECT_POLL_INTERVAL_MS, ExecRequest, exec_failed};
use crate::error::PodbotError;

/// The identity and cancellation of one attached exec session.
///
/// Grouping the target request, the daemon exec id, and the optional
/// cancellation token lets the session helpers pass them as one value, keeping
/// their argument counts within the code-health threshold.
#[derive(Clone)]
struct Session<'a> {
    /// The exec request whose container and tty policy drive the session.
    request: &'a ExecRequest,
    /// Daemon-assigned identifier of the running exec.
    exec_id: &'a str,
    /// Optional cancellation that stops the session when it fires.
    cancel: Option<CancelToken>,
}

/// Run an attached exec session by wiring stdio and streaming daemon output.
///
/// The function forwards local stdin to the exec input stream, mirrors exec
/// output to local stdout/stderr, applies terminal resize handling, and returns
/// once the attached output stream completes or an error is encountered.
///
/// `client`, `request`, and `exec_id` identify the active exec session.
/// `output` and `input` carry daemon stream traffic for the attached process.
/// `size_provider` supplies terminal dimensions used for resize propagation.
/// `host_stdin_disabled` replaces the process's stdin with an empty reader.
///
/// Returns `Ok(())` when stream forwarding completes successfully, otherwise a
/// mapped `PodbotError` describing session, stream, or resize failures.
#[expect(
    clippy::too_many_arguments,
    reason = "entrypoint signature mirrors Bollard attached exec state requirements"
)]
pub(super) async fn run_attached_session_async<C: ContainerExecClient, P: TerminalSizeProvider>(
    client: &C,
    request: &ExecRequest,
    exec_id: &str,
    mut output: Pin<Box<dyn Stream<Item = Result<LogOutput, BollardError>> + Send>>,
    input: Pin<Box<dyn AsyncWrite + Send>>,
    size_provider: &P,
    host_stdin_disabled: bool,
    cancel: Option<CancelToken>,
) -> Result<(), PodbotError> {
    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();
    let host_stdin: Pin<Box<dyn AsyncRead + Send>> = if host_stdin_disabled {
        Box::pin(tokio::io::empty())
    } else {
        default_host_stdin()
    };
    let session = Session {
        request,
        exec_id,
        cancel,
    };
    run_attached_session_with_io_async(
        client,
        session,
        &mut output,
        host_stdin,
        input,
        size_provider,
        &mut stdout,
        &mut stderr,
    )
    .await
}

/// Coordinate attached output and resize handling with an injected stdin
/// reader for an attached exec session.
/// For example, output completion requests cancellation of stdin forwarding and
/// returns without waiting for that task to stop.
#[expect(
    clippy::too_many_arguments,
    reason = "attached-session orchestration needs stream, IO, and resize state together"
)]
async fn run_attached_session_with_io_async<C, P, HostStdin>(
    client: &C,
    session: Session<'_>,
    output: &mut Pin<Box<dyn Stream<Item = Result<LogOutput, BollardError>> + Send>>,
    host_stdin: HostStdin,
    input: Pin<Box<dyn AsyncWrite + Send>>,
    size_provider: &P,
    stdout: &mut tokio::io::Stdout,
    stderr: &mut tokio::io::Stderr,
) -> Result<(), PodbotError>
where
    C: ContainerExecClient,
    P: TerminalSizeProvider,
    HostStdin: AsyncRead + Send + Unpin + 'static,
{
    let stdin_task =
        spawn_stdin_forwarding_task(host_stdin, input, forward_host_stdin_to_exec_async);
    let session_result = run_output_session_with_resize_init_async(
        client,
        session,
        output,
        size_provider,
        stdout,
        stderr,
    )
    .await;
    stop_stdin_forwarding_task(stdin_task);
    session_result
}

/// Observe a finished stdin task or abort it without awaiting blocked host
/// input.
/// For example, an unfinished terminal read cannot delay session shutdown here.
fn stop_stdin_forwarding_task(mut stdin_task: JoinHandle<io::Result<()>>) {
    if let Some(result) = (&mut stdin_task).now_or_never() {
        log_completed_stdin_forwarding_task(result);
        return;
    }

    stdin_task.abort();
    // Do not await the aborted task here. `tokio::io::stdin()` may be blocked
    // in a non-cancellable read, and shutdown should not hang waiting for that
    // task to observe cancellation.
    drop(stdin_task);
}

/// Route a completed stdin task result to its I/O or join-error diagnostic.
/// For example, successful task completion with `Ok(())` emits no warning.
fn log_completed_stdin_forwarding_task(result: Result<io::Result<()>, tokio::task::JoinError>) {
    match result {
        Ok(io_result) => log_stdin_forwarding_io_result(io_result),
        Err(error) => log_stdin_forwarding_join_error(&error),
    }
}

/// Warn when completed stdin forwarding returned an I/O failure.
/// For example, `Ok(())` leaves session diagnostics unchanged.
fn log_stdin_forwarding_io_result(result: io::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(
            error = %error,
            "stdin forwarding task exited with an I/O error",
        );
    }
}

/// Report a stdin task join failure during attached-session shutdown.
/// For example, a task panic is recorded with its join error.
fn log_stdin_forwarding_join_error(error: &tokio::task::JoinError) {
    tracing::error!(
        error = %error,
        "stdin forwarding task panicked while shutting down",
    );
}

/// Initialize resizing before entering the platform-specific output loop.
/// For example, Unix sessions also listen for subsequent terminal-size changes.
#[expect(
    clippy::too_many_arguments,
    reason = "platform-specific session loop needs stream, IO, and resize dependencies"
)]
async fn run_output_session_with_resize_init_async<
    C: ContainerExecClient,
    P: TerminalSizeProvider,
>(
    client: &C,
    session: Session<'_>,
    output: &mut Pin<Box<dyn Stream<Item = Result<LogOutput, BollardError>> + Send>>,
    size_provider: &P,
    stdout: &mut tokio::io::Stdout,
    stderr: &mut tokio::io::Stderr,
) -> Result<(), PodbotError> {
    #[cfg(unix)]
    {
        let mut sigwinch = initialize_resize_handling_async(
            client,
            session.request,
            session.exec_id,
            size_provider,
        )
        .await?;
        return run_output_loop_with_resize_async(
            client,
            session,
            size_provider,
            output,
            stdout,
            stderr,
            &mut sigwinch,
        )
        .await;
    }

    #[cfg(not(unix))]
    {
        initialize_resize_handling_async(client, session.request, session.exec_id, size_provider)
            .await?;
        run_output_loop_async(session, output, stdout, stderr).await
    }
}

/// Poll exec inspect until completion and return the reported exit code.
///
/// While the exec is still running, this function sleeps between inspect calls
/// using `EXEC_INSPECT_POLL_INTERVAL_MS`. It returns an `ExecFailed` error when
/// inspect itself fails or when completion is reported without an exit code.
pub(super) async fn wait_for_exit_code_async<C: ContainerExecClient>(
    client: &C,
    container_id: &str,
    exec_id: &str,
) -> Result<i64, PodbotError> {
    loop {
        let inspect = client
            .inspect_exec(exec_id)
            .await
            .map_err(|error| exec_failed(container_id, format!("inspect exec failed: {error}")))?;

        if inspect.running.unwrap_or(false) {
            sleep(Duration::from_millis(EXEC_INSPECT_POLL_INTERVAL_MS)).await;
            continue;
        }

        if let Some(exit_code) = inspect.exit_code {
            return Ok(exit_code);
        }

        return Err(exec_failed(
            container_id,
            format!("exec session '{exec_id}' completed without an exit code"),
        ));
    }
}

/// Write and flush one daemon chunk to its corresponding host stream.
/// For example, EOF yields `Ok(false)` and stderr records stay on host stderr.
async fn write_exec_output_chunk(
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

/// Copy host input into exec stdin, then flush and shut down the input writer.
/// For example, host EOF closes exec stdin after all copied bytes are flushed.
async fn forward_host_stdin_to_exec_async<HostStdin>(
    mut host_stdin: HostStdin,
    mut input: Pin<Box<dyn AsyncWrite + Send>>,
) -> io::Result<()>
where
    HostStdin: AsyncRead + Unpin,
{
    tokio::io::copy(&mut host_stdin, &mut input).await?;
    input.flush().await?;
    input.shutdown().await
}

/// Drain output while responding to terminal-resize notifications.
/// For example, daemon EOF completes the loop even when a resize listener
/// exists.
#[cfg(unix)]
#[expect(
    clippy::too_many_arguments,
    reason = "stream and signal loop requires explicit IO and resize state"
)]
async fn run_output_loop_with_resize_async<C: ContainerExecClient, P: TerminalSizeProvider>(
    client: &C,
    session: Session<'_>,
    size_provider: &P,
    output: &mut Pin<Box<dyn Stream<Item = Result<LogOutput, BollardError>> + Send>>,
    stdout: &mut tokio::io::Stdout,
    stderr: &mut tokio::io::Stderr,
    sigwinch: &mut Option<tokio::signal::unix::Signal>,
) -> Result<(), PodbotError> {
    let cancel = session.cancel;
    let request = session.request;
    let exec_id = session.exec_id;
    // Resolve to `Some` only when a token exists and fires, so the branch can
    // stay disabled otherwise.
    let cancel_signal = async move {
        match cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(cancel_signal);

    loop {
        tokio::select! {
            maybe_chunk = output.next() => {
                if !write_exec_output_chunk(request.container_id(), maybe_chunk, stdout, stderr).await? {
                    return Ok(());
                }
            }
            () = wait_for_sigwinch(sigwinch), if sigwinch.is_some() => {
                // A stalled resize must not hold the session after the caller
                // cancels, so race it against the same token.
                tokio::select! {
                    biased;
                    () = &mut cancel_signal => return Ok(()),
                    result = resize_exec_to_current_terminal_async(
                        client,
                        request.container_id(),
                        exec_id,
                        size_provider,
                    ) => result?,
                }
            }
            () = &mut cancel_signal => {
                // The caller asked the session to stop; return without waiting
                // for the daemon stream, which may never close on its own.
                return Ok(());
            }
        }
    }
}

#[cfg(not(unix))]
async fn run_output_loop_async(
    session: Session<'_>,
    output: &mut Pin<Box<dyn Stream<Item = Result<LogOutput, BollardError>> + Send>>,
    stdout: &mut tokio::io::Stdout,
    stderr: &mut tokio::io::Stderr,
) -> Result<(), PodbotError> {
    let request = session.request;
    let cancel_signal = async move {
        match session.cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(cancel_signal);

    loop {
        tokio::select! {
            maybe_chunk = output.next() => {
                if !write_exec_output_chunk(request.container_id(), maybe_chunk, stdout, stderr).await? {
                    return Ok(());
                }
            }
            () = &mut cancel_signal => return Ok(()),
        }
    }
}
