//! Terminal-size and resize-signal helpers for interactive exec sessions.

use std::io::IsTerminal;
use std::process::{Command, Output};

use bollard::exec::ResizeExecOptions;

use super::{ContainerExecClient, ExecRequest, exec_failed};
use crate::error::PodbotError;

/// Host utility used to query terminal rows and columns when stdio is a
/// terminal.
const STTY_COMMAND: &str = "stty";

/// Terminal dimensions passed to the daemon without swapping rows and columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TerminalSize {
    /// Number of character columns expected by the daemon resize operation.
    pub(super) width: u16,
    /// Number of character rows expected by the daemon resize operation.
    pub(super) height: u16,
}

/// Injectable source of terminal dimensions for attached-session resizing.
pub(super) trait TerminalSizeProvider {
    /// Return dimensions when available, or skip resizing when no size can be
    /// read.
    /// For example, a non-terminal input produces `None` in the system
    /// provider.
    fn terminal_size(&self) -> Option<TerminalSize>;
}

/// Host terminal-size provider using `stty size` when stdin and stdout are
/// terminals.
pub(super) struct SystemTerminalSizeProvider;

impl TerminalSizeProvider for SystemTerminalSizeProvider {
    fn terminal_size(&self) -> Option<TerminalSize> {
        if !local_stdio_is_terminal() {
            log_non_terminal_stdio_from_process();
            return None;
        }

        let output = stty_size_output()?;
        let stdout = decode_stty_stdout(output.stdout)?;
        parse_stty_size_logged(&stdout)
    }
}

/// Log why terminal size detection is skipped when local stdio is not a TTY.
///
/// `stdin_is_terminal` and `stdout_is_terminal` are passed in so the values
/// reported in the event match the decision that was taken: `terminal_size`
/// uses `&&`, so a single non-terminal stream short-circuits the second check.
pub(super) fn log_non_terminal_stdio(stdin_is_terminal: bool, stdout_is_terminal: bool) {
    tracing::debug!(
        stdin_is_terminal,
        stdout_is_terminal,
        "terminal size detection skipped because stdin or stdout is not a terminal"
    );
}

/// Report the process's own stream state when detection is skipped.
fn log_non_terminal_stdio_from_process() {
    log_non_terminal_stdio(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    );
}

/// Log why interactive resize is skipped when the request has no TTY.
///
/// The attached session only queries the size provider for TTY requests, so
/// this records the same non-terminal explanation even though the provider
/// itself is never consulted.
pub(super) fn log_resize_skipped_without_tty(request: &ExecRequest) {
    tracing::debug!(
        container_id = request.container_id(),
        "terminal size detection skipped because the exec request has no tty"
    );
}

/// Run `stty size`, returning its output only when the command succeeds.
///
/// Emits a debug event and returns `None` when `stty` cannot be executed or
/// exits with a non-zero status.
fn stty_size_output() -> Option<Output> {
    let output = Command::new(STTY_COMMAND)
        .arg("size")
        .output()
        .map_err(log_stty_spawn_failure)
        .ok()?;
    stty_output_or_log_status(output)
}

/// Emit a debug event describing a `stty` spawn failure.
///
/// The command name is reported as `STTY_COMMAND`, matching the actual
/// invocation, so tests can trigger the failure with an empty command name
/// without changing what is logged in production.
fn log_stty_spawn_failure(error: std::io::Error) -> std::io::Error {
    tracing::debug!(
        command = STTY_COMMAND,
        args = "size",
        error = %error,
        "failed to execute stty to detect terminal size"
    );
    error
}

/// Return successful output, or log the status failure and return `None`.
fn stty_output_or_log_status(output: Output) -> Option<Output> {
    if output.status.success() {
        Some(output)
    } else {
        log_stty_status_failure(&output);
        None
    }
}

/// Emit a debug event describing a non-zero `stty size` exit status.
fn log_stty_status_failure(output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    tracing::debug!(
        status = %output.status,
        exit_code = ?output.status.code(),
        stderr = stderr.trim(),
        stdout = stdout.trim(),
        "stty size exited with a non-zero status"
    );
}

/// Decode `stty size` stdout as UTF-8, logging and returning `None` on failure.
fn decode_stty_stdout(stdout: Vec<u8>) -> Option<String> {
    match String::from_utf8(stdout) {
        Ok(decoded) => Some(decoded),
        Err(error) => {
            tracing::debug!(
                error = %error,
                stdout_bytes = ?error.as_bytes(),
                "stty size output is not valid UTF-8"
            );
            None
        }
    }
}

/// Parse `stty size` output, logging and returning `None` when it is malformed.
fn parse_stty_size_logged(stdout: &str) -> Option<TerminalSize> {
    let size = parse_stty_size(stdout);
    if size.is_none() {
        tracing::debug!(stdout = ?stdout, "failed to parse stty size output");
    }
    size
}

/// Resize exec to the supplied terminal dimensions when a size is available.
/// For example, `None` from the provider succeeds without contacting the
/// daemon.
pub(super) async fn resize_exec_to_current_terminal_async<
    C: ContainerExecClient,
    P: TerminalSizeProvider,
>(
    client: &C,
    container_id: &str,
    exec_id: &str,
    size_provider: &P,
) -> Result<(), PodbotError> {
    let Some(size) = size_provider.terminal_size() else {
        return Ok(());
    };

    client
        .resize_exec(
            exec_id,
            ResizeExecOptions {
                width: size.width,
                height: size.height,
            },
        )
        .await
        .map_err(|error| exec_failed(container_id, format!("resize exec failed: {error}")))?;

    Ok(())
}

/// Parse `stty size` rows and columns into daemon width and height.
/// For example, `"42 120\n"` yields width 120 and height 42.
fn parse_stty_size(output: &str) -> Option<TerminalSize> {
    let mut parts = output.split_whitespace();
    let height = parts.next()?.parse::<u16>().ok()?;
    let width = parts.next()?.parse::<u16>().ok()?;
    Some(TerminalSize { width, height })
}

/// Require both local input and output to be terminals before querying `stty`.
/// For example, redirected stdout yields `false` even with terminal input.
fn local_stdio_is_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Subscribe to Unix window changes only for requests that allocate a TTY.
/// For example, a non-TTY request yields `Ok(None)` without a signal listener.
#[cfg(unix)]
pub(super) fn maybe_sigwinch_listener(
    request: &ExecRequest,
) -> Result<Option<tokio::signal::unix::Signal>, PodbotError> {
    if !request.tty() {
        return Ok(None);
    }

    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())
        .map(Some)
        .map_err(|error| {
            exec_failed(
                request.container_id(),
                format!("failed to subscribe to SIGWINCH: {error}"),
            )
        })
}

/// Await the next resize signal when a listener exists.
/// For example, `None` completes immediately; callers disable that select
/// branch.
#[cfg(unix)]
pub(super) async fn wait_for_sigwinch(signal: &mut Option<tokio::signal::unix::Signal>) {
    if let Some(listener) = signal.as_mut() {
        // `wait_for_sigwinch` only needs to await the `listener` notification on `signal`.
        // The returned value is intentionally ignored.
        let _ = listener.recv().await;
    }
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
