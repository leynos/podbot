//! Public CLI boundary contracts for help output and configuration failures.

#![cfg(feature = "cli")]

use std::io::Write;
use std::process::Command;

use camino::Utf8PathBuf;
use tempfile::NamedTempFile;

/// Write `content` to a temporary configuration file and return it with its path.
fn temp_config(content: &str) -> (NamedTempFile, Utf8PathBuf) {
    let mut file = NamedTempFile::new().expect("the temporary config should be created");
    file.write_all(content.as_bytes())
        .expect("the temporary config should be written");
    let path = Utf8PathBuf::try_from(file.path().to_path_buf())
        .expect("the temporary config path should be valid UTF-8");
    (file, path)
}

#[test]
fn help_exits_zero_and_writes_usage_to_stdout() {
    let output = Command::new(env!("CARGO_BIN_EXE_podbot"))
        .arg("--help")
        .env_clear()
        .output()
        .expect("the podbot binary should run");

    assert!(output.status.success(), "help must exit zero: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Usage: podbot"),
        "help must print usage to stdout: {stdout}"
    );
    assert!(
        output.stderr.is_empty(),
        "help must not write to stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn malformed_config_exits_nonzero_with_a_stderr_report() {
    let (_config_file, path) = temp_config("this is not TOML {{{\n");
    let output = Command::new(env!("CARGO_BIN_EXE_podbot"))
        .arg("ps")
        .env_clear()
        .env("PODBOT_CONFIG_PATH", path.as_str())
        .output()
        .expect("the podbot binary should run");

    assert!(!output.status.success(), "a malformed config must fail");
    assert!(
        output.stdout.is_empty(),
        "the configuration failure must not write stdout"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to parse"),
        "the failure must be reported on stderr: {stderr}"
    );
}

/// Run the binary with a clean environment, a `PODBOT_LOG` value, and explicit
/// arguments.
fn run_with_log_level(configured: Option<&str>, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_podbot"));
    command.args(args).env_clear();
    if let Some(level) = configured {
        command.env("PODBOT_LOG", level);
    }
    command.output().expect("the podbot binary should run")
}

/// Run `podbot exec` against a daemon socket that cannot be reached.
///
/// The command runs after `init_diagnostics`, so a configured subscriber
/// observes the configuration-discovery debug event emitted while loading
/// configuration. `DOCKER_HOST` provides an explicit socket so the failure
/// comes from the unreachable daemon rather than a missing-socket error.
fn run_exec_with_log_level(configured: Option<&str>) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_podbot"));
    command
        .args(["exec", "unreachable-container", "true"])
        .env_clear()
        .env("DOCKER_HOST", "unix:///nonexistent/podbot-test.sock");
    if let Some(level) = configured {
        command.env("PODBOT_LOG", level);
    }
    command.output().expect("the podbot binary should run")
}

#[test]
fn diagnostic_logging_is_quiet_by_default() {
    let output = run_exec_with_log_level(None);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("DEBUG") && !stderr.contains("TRACE"),
        "quiet default must not emit diagnostics: {stderr}"
    );
}

/// Requested diagnostics reach stderr after `init_diagnostics` runs, and never
/// pollute the stdout that carries CLI output.
#[test]
fn diagnostic_logging_writes_debug_events_to_stderr_only() {
    let output = run_exec_with_log_level(Some("debug"));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DEBUG"),
        "debug logging must reach stderr: {stderr}"
    );
    assert!(
        stderr.contains("configuration discovery environment source selected"),
        "the post-init discovery event should be captured: {stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("DEBUG"),
        "diagnostics must not use stdout: {stdout}"
    );
}

#[test]
fn diagnostic_logging_rejects_unknown_levels() {
    let output = run_with_log_level(Some("verbose"), &["ps"]);

    assert!(
        !output.status.success(),
        "unknown PODBOT_LOG values must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("PODBOT_LOG"),
        "the failure must name the variable: {stderr}"
    );
}
