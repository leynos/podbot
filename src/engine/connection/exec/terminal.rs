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
        let stdin_is_terminal = std::io::stdin().is_terminal();
        let stdout_is_terminal = std::io::stdout().is_terminal();
        terminal_size_with(stdin_is_terminal, stdout_is_terminal, run_stty_size)
    }
}

/// Observe one detection attempt and map any failure to `None`.
///
/// This is the single logging boundary. The stream flags and the `stty` runner
/// are parameters so every failure path can be driven deterministically
/// without a real terminal, while `SystemTerminalSizeProvider` supplies the
/// process stream state and the host `stty` command.
fn terminal_size_with(
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    run_stty: impl FnOnce() -> std::io::Result<Output>,
) -> Option<TerminalSize> {
    match detect_terminal_size(stdin_is_terminal, stdout_is_terminal, run_stty) {
        Ok(size) => Some(size),
        Err(error) => {
            log_detection_failure(&error);
            None
        }
    }
}

/// Why terminal-size detection produced no dimensions.
///
/// The variants are the five failure paths the issue asks to surface, kept
/// separate from logging so detection stays pure and testable.
#[derive(Debug)]
pub(super) enum TerminalSizeError {
    /// Standard input or standard output is not a terminal.
    NotTerminal {
        /// Whether standard input is a terminal.
        stdin_is_terminal: bool,
        /// Whether standard output is a terminal.
        stdout_is_terminal: bool,
    },
    /// The `stty size` command could not be executed.
    Spawn(std::io::Error),
    /// The `stty size` command exited with a non-zero status.
    Status(Output),
    /// The command output was not valid UTF-8.
    InvalidUtf8(std::string::FromUtf8Error),
    /// The output could not be parsed into dimensions.
    Unparsable {
        /// The raw stdout that failed to parse.
        stdout: String,
    },
}

/// Determine terminal dimensions without logging.
///
/// `stdin_is_terminal` and `stdout_is_terminal` are the caller-observed stream
/// states, and `run_stty` performs the `stty size` query. Passing both in keeps
/// detection free of ambient reads and side effects, so tests drive every
/// failure path directly.
fn detect_terminal_size(
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    run_stty: impl FnOnce() -> std::io::Result<Output>,
) -> Result<TerminalSize, TerminalSizeError> {
    if !(stdin_is_terminal && stdout_is_terminal) {
        return Err(TerminalSizeError::NotTerminal {
            stdin_is_terminal,
            stdout_is_terminal,
        });
    }

    let output = run_stty().map_err(TerminalSizeError::Spawn)?;
    if !output.status.success() {
        return Err(TerminalSizeError::Status(output));
    }

    let stdout = String::from_utf8(output.stdout).map_err(TerminalSizeError::InvalidUtf8)?;
    parse_stty_size(&stdout).ok_or(TerminalSizeError::Unparsable { stdout })
}

/// Run `stty size` with the host's `stty` command.
fn run_stty_size() -> std::io::Result<Output> {
    Command::new(STTY_COMMAND).arg("size").output()
}

/// Emit exactly one debug event describing why detection returned no size.
fn log_detection_failure(error: &TerminalSizeError) {
    match error {
        TerminalSizeError::NotTerminal {
            stdin_is_terminal,
            stdout_is_terminal,
        } => tracing::debug!(
            stdin_is_terminal,
            stdout_is_terminal,
            "terminal size detection skipped because stdin or stdout is not a terminal"
        ),
        TerminalSizeError::Spawn(spawn_error) => tracing::debug!(
            command = STTY_COMMAND,
            args = "size",
            error = %spawn_error,
            "failed to execute stty to detect terminal size"
        ),
        TerminalSizeError::Status(output) => {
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
        TerminalSizeError::InvalidUtf8(utf8_error) => tracing::debug!(
            error = %utf8_error,
            stdout_bytes = ?utf8_error.as_bytes(),
            "stty size output is not valid UTF-8"
        ),
        TerminalSizeError::Unparsable { stdout } => {
            tracing::debug!(stdout = ?stdout, "failed to parse stty size output");
        }
    }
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
