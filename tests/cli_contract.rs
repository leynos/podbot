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
