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
mod tests {
    //! Unit tests for terminal size discovery and resize handling.

    use super::{
        decode_stty_stdout, log_non_terminal_stdio, log_stty_spawn_failure, parse_stty_size,
        parse_stty_size_logged, stty_output_or_log_status,
    };
    use rstest::rstest;

    #[rstest]
    #[case("42 120\n", Some((120, 42)))]
    #[case("42 120   \n", Some((120, 42)))]
    #[case("  42   120", Some((120, 42)))]
    #[case("42\n120", Some((120, 42)))]
    #[case("120 42", Some((42, 120)))]
    #[case("foo", None)]
    #[case("42", None)]
    #[case("", None)]
    #[case("0 0", Some((0, 0)))]
    #[case("65535 65535", Some((65535, 65535)))]
    fn parse_stty_size_returns_expected_dimensions(
        #[case] input: &str,
        #[case] expected: Option<(u16, u16)>,
    ) {
        let parsed = parse_stty_size(input);
        assert_eq!(parsed.map(|size| (size.width, size.height)), expected);
    }

    /// The non-TTY skip reports which stream is not a terminal.
    #[test]
    #[tracing_test::traced_test]
    fn log_non_terminal_stdio_reports_which_stream_is_not_a_terminal() {
        log_non_terminal_stdio(false, true);

        assert!(
            logs_contain(
                "terminal size detection skipped because stdin or stdout is not a terminal"
            ),
            "non-TTY skip should be logged"
        );
        assert!(
            logs_contain("stdin_is_terminal=false"),
            "skip should report the non-terminal stdin"
        );
        assert!(
            logs_contain("stdout_is_terminal=true"),
            "skip should report the terminal stdout"
        );
    }

    /// A spawn failure is logged and the original error is preserved.
    #[test]
    #[tracing_test::traced_test]
    fn log_stty_spawn_failure_reports_the_command_and_error() {
        let error = std::io::Error::new(std::io::ErrorKind::NotFound, "stty not found");
        let returned = log_stty_spawn_failure(error);

        assert_eq!(
            returned.kind(),
            std::io::ErrorKind::NotFound,
            "the original error should be preserved"
        );
        assert!(
            logs_contain("failed to execute stty to detect terminal size"),
            "spawn failure should be logged"
        );
        assert!(
            logs_contain("command=stty"),
            "spawn failure should name the command"
        );
        assert!(
            logs_contain("stty not found"),
            "spawn failure should include the error"
        );
    }

    /// A non-zero exit logs the status, code and trimmed stderr, and returns
    /// no output.
    #[cfg(unix)]
    #[test]
    #[tracing_test::traced_test]
    fn stty_output_or_log_status_reports_non_zero_exit() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::{ExitStatus, Output};

        let failing = Output {
            status: ExitStatus::from_raw(1 << 8),
            stdout: b"partial".to_vec(),
            stderr: b"Inappropriate ioctl".to_vec(),
        };

        assert!(
            stty_output_or_log_status(failing).is_none(),
            "a non-zero status should not yield output"
        );
        assert!(
            logs_contain("stty size exited with a non-zero status"),
            "status failure should be logged"
        );
        assert!(
            logs_contain("exit_code=Some(1)"),
            "status failure should include the exit code"
        );
        assert!(
            logs_contain("Inappropriate ioctl"),
            "status failure should include trimmed stderr"
        );
    }

    /// A successful status returns output without logging.
    #[cfg(unix)]
    #[test]
    #[tracing_test::traced_test]
    fn stty_output_or_log_status_returns_successful_output_silently() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::{ExitStatus, Output};

        let successful = Output {
            status: ExitStatus::from_raw(0),
            stdout: b"42 120\n".to_vec(),
            stderr: Vec::new(),
        };
        let output =
            stty_output_or_log_status(successful).expect("a successful status should yield output");

        assert_eq!(output.stdout, b"42 120\n");
        assert!(
            !logs_contain("stty size exited with a non-zero status"),
            "a successful status should not log a status failure"
        );
    }

    /// Invalid UTF-8 is logged and rejected.
    #[test]
    #[tracing_test::traced_test]
    fn decode_stty_stdout_logs_invalid_utf8_and_returns_none() {
        assert!(
            decode_stty_stdout(vec![0xff, 0xfe]).is_none(),
            "invalid UTF-8 should not decode"
        );

        assert!(
            logs_contain("stty size output is not valid UTF-8"),
            "decode failure should be logged"
        );
        assert!(
            logs_contain("stdout_bytes"),
            "decode failure should include the raw bytes"
        );
        assert!(
            logs_contain("invalid utf-8"),
            "decode failure should include the UTF-8 error"
        );
    }

    /// Unparsable output is logged and rejected.
    #[test]
    #[tracing_test::traced_test]
    fn parse_stty_size_logged_logs_unparsable_output_and_returns_none() {
        assert!(
            parse_stty_size_logged("not a size").is_none(),
            "unparsable output should not produce a size"
        );

        assert!(
            logs_contain("failed to parse stty size output"),
            "parse failure should be logged"
        );
        assert!(
            logs_contain("not a size"),
            "parse failure should include the raw stdout"
        );
    }
}
