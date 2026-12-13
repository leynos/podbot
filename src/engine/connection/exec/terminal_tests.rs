//! Unit tests for terminal size discovery, failure diagnostics and resize
//! handling.
//!
//! Events are captured with `#[tracing_test::traced_test]`, which installs one
//! process-global subscriber before any callsite initializes.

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
        logs_contain("terminal size detection skipped because stdin or stdout is not a terminal"),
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
        logs_contain("command=\"stty\""),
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
