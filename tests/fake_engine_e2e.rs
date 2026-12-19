//! Binary-level orchestration tests against a fake Docker API server.
//!
//! These tests run the real `podbot` executable with `--engine-socket`
//! pointed at a Unix-socket Docker API double. They exercise the full CLI
//! boundary for `ps`, `stop`, `run`, and the token-daemon refusal paths, and
//! assert the engine requests each command actually issued.

#![cfg(all(feature = "cli", feature = "experimental"))]

mod fake_engine_helpers;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use bollard::models::{
    ContainerConfig, ContainerInspectResponse, ContainerState, ContainerSummary,
    ContainerSummaryStateEnum, MountPoint,
};
use fake_engine_helpers::{FakeEngine, FakeEngineConfig};
use tempfile::TempDir;

const MANAGED: &str = "io.podbot.managed";
const REPOSITORY: &str = "io.podbot.repository";
const BRANCH: &str = "io.podbot.branch";

/// Build the ownership label map used on managed containers.
fn managed_labels(repository: &str, branch: &str) -> HashMap<String, String> {
    HashMap::from([
        (String::from(MANAGED), String::from("true")),
        (String::from(REPOSITORY), String::from(repository)),
        (String::from(BRANCH), String::from(branch)),
    ])
}

/// Build an inspect response with the supplied state, labels, and mounts.
fn inspection(
    id: &str,
    running: bool,
    labels: Option<HashMap<String, String>>,
    mounts: Option<Vec<MountPoint>>,
) -> ContainerInspectResponse {
    ContainerInspectResponse {
        id: Some(String::from(id)),
        state: Some(ContainerState {
            running: Some(running),
            ..ContainerState::default()
        }),
        config: Some(ContainerConfig {
            labels,
            ..ContainerConfig::default()
        }),
        mounts,
        ..ContainerInspectResponse::default()
    }
}

/// Build a list summary for one managed container.
fn summary(id: &str, name: &str, created: i64) -> ContainerSummary {
    ContainerSummary {
        id: Some(String::from(id)),
        names: Some(vec![format!("/{name}")]),
        image: Some(String::from("ghcr.io/example/sandbox:latest")),
        state: Some(ContainerSummaryStateEnum::RUNNING),
        status: Some(String::from("Up 2 minutes")),
        created: Some(created),
        labels: Some(managed_labels("owner/name", "main")),
        ..ContainerSummary::default()
    }
}

/// Write a configuration file into `dir` and return its path.
fn write_config(dir: &TempDir, contents: &str) -> PathBuf {
    let dir_path = camino::Utf8Path::from_path(dir.path()).expect("temp dir path should be UTF-8");
    let handle = cap_std::fs_utf8::Dir::open_ambient_dir(dir_path, cap_std::ambient_authority())
        .expect("temp dir should open");
    handle
        .write("config.toml", contents.as_bytes())
        .expect("config should be written");
    dir.path().join("config.toml")
}

/// Run the binary with isolated host directories and explicit arguments.
fn run_cli(engine: &FakeEngine, config: Option<&Path>, args: &[&str]) -> Output {
    let home = tempfile::tempdir().expect("home temp dir should be created");
    let runtime = tempfile::tempdir().expect("runtime temp dir should be created");
    let home_path = camino::Utf8Path::from_path(home.path()).expect("home path should be UTF-8");
    let runtime_path =
        camino::Utf8Path::from_path(runtime.path()).expect("runtime path should be UTF-8");
    let mut command = Command::new(env!("CARGO_BIN_EXE_podbot"));
    command
        .env_clear()
        .env("HOME", home_path.as_str())
        .env("XDG_CONFIG_HOME", home_path.as_str())
        .env("XDG_CONFIG_DIRS", home_path.as_str())
        .env("XDG_RUNTIME_DIR", runtime_path.as_str())
        .arg("--engine-socket")
        .arg(engine.socket_uri());
    if let Some(path) = config {
        command.arg("--config").arg(path);
    }
    command.args(args);
    command.output().expect("podbot binary should run")
}

/// Return whether the engine recorded a request with this method and fragment.
fn requested(engine: &FakeEngine, method: &str, fragment: &str) -> bool {
    engine
        .requests()
        .iter()
        .any(|request| request.method == method && request.target.contains(fragment))
}

/// Build a host-mount configuration that needs no GitHub credentials or host
/// credential copies.
fn host_mount_toml(host_path: &str) -> String {
    format!(
        "image = \"ghcr.io/example/sandbox:latest\"\n\n[creds]\ncopy_claude = false\n\
         copy_codex = false\n\n[workspace]\nsource = \"host_mount\"\nhost_path = \"{host_path}\"\n\
         container_path = \"/workspace\"\n"
    )
}

/// Build a configuration with complete GitHub App fields and no real key file;
/// the token daemon refuses unmanaged or unmounted targets before loading it.
const TOKEN_DAEMON_CONFIG: &str = concat!(
    "[github]\n",
    "app_id = 1\n",
    "installation_id = 2\n",
    "private_key_path = \"/nonexistent/podbot-test.pem\"\n",
);

#[test]
fn ps_lists_managed_containers_newest_first() {
    let mut config = FakeEngineConfig::new();
    config.list = vec![
        summary("0123456789ab-older", "podbot-older", 1_700_000_000),
        summary("0123456789cd-newer", "podbot-newer", 1_700_000_100),
    ];
    let engine = FakeEngine::start(config).expect("fake engine should start");

    let output = run_cli(&engine, None, &["ps"]);

    assert!(output.status.success(), "ps must succeed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("CONTAINER ID"), "missing heading: {stdout}");
    assert!(
        stdout.contains("owner/name"),
        "missing repository: {stdout}"
    );
    assert!(stdout.contains("main"), "missing branch: {stdout}");
    let newer = stdout
        .find("podbot-newer")
        .expect("newer container should be listed");
    let older = stdout
        .find("podbot-older")
        .expect("older container should be listed");
    assert!(newer < older, "newest container should be listed first");
    assert!(
        requested(&engine, "GET", "/containers/json"),
        "ps should query the engine list endpoint"
    );
}

#[test]
fn ps_reports_an_empty_listing() {
    let engine = FakeEngine::start(FakeEngineConfig::new()).expect("fake engine should start");

    let output = run_cli(&engine, None, &["ps"]);

    assert!(output.status.success(), "ps must succeed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "No podbot containers are running.");
}

#[test]
fn stop_stops_a_managed_running_container() {
    let mut config = FakeEngineConfig::new();
    config.inspections.insert(
        String::from("ctr-1"),
        inspection(
            "ctr-1",
            true,
            Some(managed_labels("owner/name", "main")),
            None,
        ),
    );
    let engine = FakeEngine::start(config).expect("fake engine should start");

    let output = run_cli(&engine, None, &["stop", "ctr-1"]);

    assert!(output.status.success(), "stop must succeed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Stopped container ctr-1"), "{stdout}");
    assert!(requested(&engine, "GET", "/containers/ctr-1/json"));
    assert!(requested(&engine, "POST", "/containers/ctr-1/stop"));
}

#[test]
fn stop_refuses_an_unmanaged_container() {
    let mut config = FakeEngineConfig::new();
    config
        .inspections
        .insert(String::from("ctr-1"), inspection("ctr-1", true, None, None));
    let engine = FakeEngine::start(config).expect("fake engine should start");

    let output = run_cli(&engine, None, &["stop", "ctr-1"]);

    assert!(!output.status.success(), "stop must refuse the container");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not managed"), "stderr: {stderr}");
    assert!(
        !requested(&engine, "POST", "/stop"),
        "an unmanaged container must not be stopped"
    );
}

#[test]
fn run_completes_a_host_mount_session_and_tears_down() {
    let workspace = tempfile::tempdir().expect("workspace temp dir should be created");
    let config_dir = tempfile::tempdir().expect("config temp dir should be created");
    let workspace_path =
        camino::Utf8Path::from_path(workspace.path()).expect("workspace path should be UTF-8");
    let config_path = write_config(&config_dir, &host_mount_toml(workspace_path.as_str()));
    let mut engine_config = FakeEngineConfig::new();
    engine_config.agent_exit_code = 0;
    let engine = FakeEngine::start(engine_config).expect("fake engine should start");

    let output = run_cli(
        &engine,
        Some(&config_path),
        &["run", "--repo", "owner/name", "--branch", "main"],
    );

    assert!(
        output.status.success(),
        "run must succeed: {output:?}, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("owner/name"),
        "missing repository: {stdout}"
    );
    assert!(
        stdout.contains("fake agent output"),
        "agent output should reach stdout: {stdout}"
    );
    assert!(requested(&engine, "POST", "/containers/create"));
    assert!(requested(&engine, "POST", "/containers/ctr-run/start"));
    assert!(requested(&engine, "POST", "/containers/ctr-run/exec"));
    assert!(requested(&engine, "POST", "/exec/exec-1/start"));
    assert!(requested(&engine, "GET", "/exec/exec-1/json"));
    assert!(requested(&engine, "POST", "/containers/ctr-run/stop"));
    assert!(requested(&engine, "DELETE", "/containers/ctr-run"));
}

#[test]
fn run_propagates_a_non_zero_agent_exit_code() {
    let workspace = tempfile::tempdir().expect("workspace temp dir should be created");
    let config_dir = tempfile::tempdir().expect("config temp dir should be created");
    let workspace_path =
        camino::Utf8Path::from_path(workspace.path()).expect("workspace path should be UTF-8");
    let config_path = write_config(&config_dir, &host_mount_toml(workspace_path.as_str()));
    let mut engine_config = FakeEngineConfig::new();
    engine_config.agent_exit_code = 42;
    let engine = FakeEngine::start(engine_config).expect("fake engine should start");

    let output = run_cli(
        &engine,
        Some(&config_path),
        &["run", "--repo", "owner/name", "--branch", "main"],
    );

    assert_eq!(
        output.status.code(),
        Some(42),
        "run should exit with the agent's code: {output:?}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("fake agent output"),
        "agent output should reach stdout: {stdout}"
    );
    assert!(requested(&engine, "POST", "/containers/ctr-run/stop"));
    assert!(requested(&engine, "DELETE", "/containers/ctr-run"));
}

#[test]
fn token_daemon_refuses_an_unmanaged_container() {
    let config_dir = tempfile::tempdir().expect("config temp dir should be created");
    let config_path = write_config(&config_dir, TOKEN_DAEMON_CONFIG);
    let mut engine_config = FakeEngineConfig::new();
    engine_config.inspections.insert(
        String::from("test-ctr"),
        inspection("test-ctr", true, None, None),
    );
    let engine = FakeEngine::start(engine_config).expect("fake engine should start");

    let output = run_cli(&engine, Some(&config_path), &["token-daemon", "test-ctr"]);

    assert!(
        !output.status.success(),
        "token daemon must refuse an unmanaged container"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not managed"), "stderr: {stderr}");
    assert!(requested(&engine, "GET", "/containers/test-ctr/json"));
}

#[test]
fn token_daemon_refuses_a_container_without_a_token_mount() {
    let config_dir = tempfile::tempdir().expect("config temp dir should be created");
    let config_path = write_config(&config_dir, TOKEN_DAEMON_CONFIG);
    let mut engine_config = FakeEngineConfig::new();
    engine_config.inspections.insert(
        String::from("test-ctr"),
        inspection(
            "test-ctr",
            true,
            Some(managed_labels("owner/name", "main")),
            None,
        ),
    );
    let engine = FakeEngine::start(engine_config).expect("fake engine should start");

    let output = run_cli(&engine, Some(&config_path), &["token-daemon", "test-ctr"]);

    assert!(
        !output.status.success(),
        "token daemon must refuse a container without a token mount"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("container.token_mount"),
        "stderr should name the missing mount: {stderr}"
    );
}
