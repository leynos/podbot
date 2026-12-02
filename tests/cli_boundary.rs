//! Process-boundary tests for the `podbot` CLI.
//!
//! These tests run the compiled binary rather than calling Clap in-process.
//! They pin the observable contract an operator sees: the exit status and the
//! stream each kind of output belongs to.

#![cfg(feature = "cli")]

use std::process::{Command, Output};

/// Run the compiled `podbot` binary with `args`.
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_podbot"))
        .args(args)
        .output()
        .expect("podbot binary should execute")
}

/// Help is a successful request written to standard output.
#[test]
fn binary_help_succeeds_and_writes_stdout() {
    let output = run(&["--help"]);

    assert!(output.status.success(), "help should exit successfully");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Usage:"),
        "help should write usage to stdout: {stdout}"
    );
    assert!(
        output.stderr.is_empty(),
        "help should not write to stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A missing required argument is a usage error on standard error.
#[test]
fn binary_missing_argument_fails_with_stderr() {
    let output = run(&["run"]);

    assert_eq!(
        output.status.code(),
        Some(2),
        "a usage error should exit with code 2"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--repo"),
        "the error should name the missing argument: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "a usage error should not write to stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// An unknown subcommand is a usage error on standard error.
#[test]
fn binary_unknown_subcommand_fails_with_stderr() {
    let output = run(&["not-a-command"]);

    assert_eq!(
        output.status.code(),
        Some(2),
        "an unknown subcommand should exit with code 2"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unrecognized subcommand"),
        "the error should report the unknown subcommand: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "a usage error should not write to stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}
