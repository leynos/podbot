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

#[test]
fn diagnostic_logging_is_quiet_by_default() {
    let output = run_with_log_level(None, &["--help"]);

    assert!(output.status.success(), "help should succeed: {output:?}");
    assert!(
        output.stderr.is_empty(),
        "quiet default must not write stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Requested diagnostics never pollute stdout, which carries CLI output.
#[test]
fn diagnostic_logging_keeps_stdout_clean() {
    let output = run_with_log_level(Some("debug"), &["--help"]);

    assert!(output.status.success(), "help should succeed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("DEBUG"),
        "diagnostics must not use stdout: {stdout}"
    );
    assert!(
        stdout.contains("Usage: podbot"),
        "the command's own output must remain on stdout: {stdout}"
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
