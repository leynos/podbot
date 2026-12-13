//! Unit tests for terminal size discovery, failure diagnostics and resize
//! handling.
//!
//! Detection is exercised through `detect_terminal_size` with injected stream
//! state and a stub `stty` runner, so every failure path is reachable without a
//! real terminal. Events are captured with `#[tracing_test::traced_test]`,
//! which installs one process-global subscriber before any callsite
//! initializes.

use super::{TerminalSizeError, TerminalSizeProvider, detect_terminal_size, parse_stty_size};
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

/// Build a `stty` runner that returns the supplied result once.
fn stty_runner(
    result: std::io::Result<std::process::Output>,
) -> impl FnOnce() -> std::io::Result<std::process::Output> {
    move || result
}

/// Build an `Output` with the given exit code and captured streams.
#[cfg(unix)]
fn output_with(status_code: i32, stdout: &[u8], stderr: &[u8]) -> std::process::Output {
    use std::os::unix::process::ExitStatusExt;
    std::process::Output {
        status: std::process::ExitStatus::from_raw(status_code << 8),
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    }
}

/// Build a successful `Output` with the given stdout on any platform.
#[cfg(not(unix))]
fn successful_output_with(stdout: &[u8]) -> std::process::Output {
    std::process::Output {
        status: std::process::ExitStatus::default(),
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
    }
}

/// Build a successful `Output` with the given stdout on any platform.
#[cfg(unix)]
fn successful_output_with(stdout: &[u8]) -> std::process::Output {
    output_with(0, stdout, b"")
}

/// Detect with both streams reported as terminals and the supplied output.
fn detect_with_output(
    output: std::process::Output,
) -> Result<super::TerminalSize, TerminalSizeError> {
    detect_terminal_size(true, true, stty_runner(Ok(output)))
}

/// Detection succeeds with a parsed size when both streams are terminals and
/// the command prints a valid size.
#[test]
fn detect_terminal_size_parses_successful_output() {
    let size =
        detect_with_output(successful_output_with(b"42 120\n")).expect("valid output should parse");
    assert_eq!((size.width, size.height), (120, 42));
}

/// A non-terminal stream yields `NotTerminal` without running `stty`.
#[test]
fn detect_terminal_size_reports_non_terminal_streams_without_running_stty() {
    let result = detect_terminal_size(false, true, || {
        panic!("stty must not run when stdio is not a terminal")
    });

    match result {
        Err(TerminalSizeError::NotTerminal {
            stdin_is_terminal,
            stdout_is_terminal,
        }) => {
            assert!(!stdin_is_terminal);
            assert!(stdout_is_terminal);
        }
        other => panic!("expected NotTerminal, got {other:?}"),
    }
}

/// A `stty` execution error yields `Spawn` carrying the original error.
#[test]
fn detect_terminal_size_reports_spawn_failure() {
    let result = detect_terminal_size(true, true, || {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "stty not found",
        ))
    });

    match result {
        Err(TerminalSizeError::Spawn(error)) => {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("expected Spawn, got {other:?}"),
    }
}

/// A non-zero exit yields `Status` carrying the output.
#[cfg(unix)]
#[test]
fn detect_terminal_size_reports_non_zero_status() {
    let result = detect_terminal_size(
        true,
        true,
        stty_runner(Ok(output_with(1, b"partial", b"ioctl"))),
    );

    match result {
        Err(TerminalSizeError::Status(output)) => {
            assert_eq!(output.status.code(), Some(1));
            assert_eq!(output.stderr, b"ioctl");
        }
        other => panic!("expected Status, got {other:?}"),
    }
}

/// Invalid UTF-8 yields `InvalidUtf8`.
#[test]
fn detect_terminal_size_reports_invalid_utf8() {
    let result = detect_with_output(successful_output_with(&[0xff, 0xfe]));

    assert!(matches!(result, Err(TerminalSizeError::InvalidUtf8(_))));
}

/// Unparsable output yields `Unparsable` carrying the raw stdout.
#[test]
fn detect_terminal_size_reports_unparsable_output() {
    let result = detect_with_output(successful_output_with(b"not a size"));

    match result {
        Err(TerminalSizeError::Unparsable { stdout }) => {
            assert_eq!(stdout, "not a size");
        }
        other => panic!("expected Unparsable, got {other:?}"),
    }
}

/// The provider logs the non-TTY event when standard streams are redirected.
///
/// Under `cargo test` standard input and output are not terminals, so the
/// production path takes the non-TTY branch and returns `None`.
#[test]
#[tracing_test::traced_test]
fn terminal_size_logs_non_terminal_stdio_and_returns_none() {
    assert!(
        super::SystemTerminalSizeProvider.terminal_size().is_none(),
        "redirected stdio should yield no size"
    );
    assert!(
        logs_contain("terminal size detection skipped because stdin or stdout is not a terminal"),
        "the production path should log the non-TTY skip"
    );
}

/// The logging boundary reports the non-TTY failure and returns `None`.
#[test]
#[tracing_test::traced_test]
fn terminal_size_with_logs_non_terminal_and_returns_none() {
    let result = super::terminal_size_with(false, true, || {
        panic!("stty must not run when stdio is not a terminal")
    });

    assert!(
        result.is_none(),
        "a non-terminal stream should yield no size"
    );
    assert!(logs_contain(
        "terminal size detection skipped because stdin or stdout is not a terminal"
    ));
    assert!(logs_contain("stdin_is_terminal=false"));
}

/// The logging boundary reports a spawn failure and returns `None`.
#[test]
#[tracing_test::traced_test]
fn terminal_size_with_logs_spawn_failure_and_returns_none() {
    let result = super::terminal_size_with(true, true, || {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "stty not found",
        ))
    });

    assert!(result.is_none(), "a spawn failure should yield no size");
    assert!(logs_contain(
        "failed to execute stty to detect terminal size"
    ));
    assert!(logs_contain("command=\"stty\""));
    assert!(logs_contain("stty not found"));
}

/// The logging boundary reports a non-zero status with its details and returns
/// `None`.
#[cfg(unix)]
#[test]
#[tracing_test::traced_test]
fn terminal_size_with_logs_status_failure_and_returns_none() {
    let result = super::terminal_size_with(
        true,
        true,
        stty_runner(Ok(output_with(1, b"partial", b"Inappropriate ioctl"))),
    );

    assert!(result.is_none(), "a non-zero status should yield no size");
    assert!(logs_contain("stty size exited with a non-zero status"));
    assert!(logs_contain("exit_code=Some(1)"));
    assert!(logs_contain("Inappropriate ioctl"));
}

/// The logging boundary reports invalid UTF-8 with the raw bytes and returns
/// `None`.
#[test]
#[tracing_test::traced_test]
fn terminal_size_with_logs_invalid_utf8_and_returns_none() {
    let result = super::terminal_size_with(
        true,
        true,
        stty_runner(Ok(successful_output_with(&[0xff, 0xfe]))),
    );

    assert!(result.is_none(), "invalid UTF-8 should yield no size");
    assert!(logs_contain("stty size output is not valid UTF-8"));
    assert!(logs_contain("stdout_bytes"));
}

/// The logging boundary reports unparsable output with the raw stdout and
/// returns `None`.
#[test]
#[tracing_test::traced_test]
fn terminal_size_with_logs_unparsable_output_and_returns_none() {
    let result = super::terminal_size_with(
        true,
        true,
        stty_runner(Ok(successful_output_with(b"not a size"))),
    );

    assert!(result.is_none(), "unparsable output should yield no size");
    assert!(logs_contain("failed to parse stty size output"));
    assert!(logs_contain("not a size"));
}

/// The boundary logs the spawn failure variant.
#[test]
#[tracing_test::traced_test]
fn log_detection_failure_reports_spawn() {
    super::log_detection_failure(&TerminalSizeError::Spawn(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "stty not found",
    )));

    assert!(logs_contain(
        "failed to execute stty to detect terminal size"
    ));
}

/// The boundary logs the unparsable variant with the raw stdout.
#[test]
#[tracing_test::traced_test]
fn log_detection_failure_reports_unparsable() {
    super::log_detection_failure(&TerminalSizeError::Unparsable {
        stdout: String::from("not a size"),
    });

    assert!(logs_contain("failed to parse stty size output"));
    assert!(logs_contain("not a size"));
}

/// The boundary logs the non-terminal variant with both stream flags.
#[test]
#[tracing_test::traced_test]
fn log_detection_failure_reports_non_terminal() {
    super::log_detection_failure(&TerminalSizeError::NotTerminal {
        stdin_is_terminal: false,
        stdout_is_terminal: true,
    });

    assert!(logs_contain(
        "terminal size detection skipped because stdin or stdout is not a terminal"
    ));
    assert!(logs_contain("stdin_is_terminal=false"));
}

/// The non-zero status event carries the status, exit code and trimmed stderr.
#[cfg(unix)]
#[test]
#[tracing_test::traced_test]
fn log_detection_failure_reports_status_details() {
    super::log_detection_failure(&TerminalSizeError::Status(output_with(
        1,
        b"partial",
        b"Inappropriate ioctl",
    )));

    assert!(logs_contain("stty size exited with a non-zero status"));
    assert!(logs_contain("exit_code=Some(1)"));
    assert!(logs_contain("Inappropriate ioctl"));
}

/// The invalid UTF-8 event carries the raw bytes.
#[test]
#[tracing_test::traced_test]
fn log_detection_failure_reports_invalid_utf8_bytes() {
    let error = String::from_utf8(vec![0xff, 0xfe]).expect_err("bytes are not UTF-8");
    super::log_detection_failure(&TerminalSizeError::InvalidUtf8(error));

    assert!(logs_contain("stty size output is not valid UTF-8"));
    assert!(logs_contain("stdout_bytes"));
}
