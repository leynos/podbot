//! Typed fixtures and scenario helpers for the binary fake-engine tests.
//!
//! Keeping the fixture builders here keeps the test module focused on the
//! assertions while still exercising the real CLI boundary.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use bollard::models::{
    ContainerConfig, ContainerInspectResponse, ContainerState, ContainerSummary,
    ContainerSummaryStateEnum, MountPoint,
};
use camino::Utf8Path;
use tempfile::TempDir;

use super::{FakeEngine, FakeEngineConfig};

const MANAGED: &str = "io.podbot.managed";
const REPOSITORY: &str = "io.podbot.repository";
const BRANCH: &str = "io.podbot.branch";

/// Container identifier used in test fixtures.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContainerId(&'static str);

impl ContainerId {
    /// Return the identifier text.
    #[must_use]
    pub(crate) const fn text(self) -> &'static str {
        self.0
    }
}

/// Managed container returned by the list endpoint.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ListedContainer {
    /// Older container in the list response.
    Older,
    /// Newer container in the list response.
    Newer,
}

impl ListedContainer {
    const fn id(self) -> ContainerId {
        match self {
            Self::Older => ContainerId("0123456789ab-older"),
            Self::Newer => ContainerId("0123456789cd-newer"),
        }
    }

    /// Return the container name shown by `podbot ps`.
    #[must_use]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Older => "podbot-older",
            Self::Newer => "podbot-newer",
        }
    }

    const fn created(self) -> i64 {
        match self {
            Self::Older => 1_700_000_000,
            Self::Newer => 1_700_000_100,
        }
    }
}

/// Expected request recorded by the fake engine.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExpectedRequest {
    method: &'static str,
    fragment: &'static str,
}

impl ExpectedRequest {
    pub(crate) const LIST_CONTAINERS: Self = Self {
        method: "GET",
        fragment: "/containers/json",
    };
    pub(crate) const INSPECT_STOPPED: Self = Self {
        method: "GET",
        fragment: "/containers/ctr-1/json",
    };
    pub(crate) const STOP_STOPPED: Self = Self {
        method: "POST",
        fragment: "/containers/ctr-1/stop",
    };
    pub(crate) const STOP_ANY: Self = Self {
        method: "POST",
        fragment: "/stop",
    };
    pub(crate) const CREATE_CONTAINER: Self = Self {
        method: "POST",
        fragment: "/containers/create",
    };
    pub(crate) const START_RUN: Self = Self {
        method: "POST",
        fragment: "/containers/ctr-run/start",
    };
    pub(crate) const CREATE_EXEC: Self = Self {
        method: "POST",
        fragment: "/containers/ctr-run/exec",
    };
    pub(crate) const START_EXEC: Self = Self {
        method: "POST",
        fragment: "/exec/exec-1/start",
    };
    pub(crate) const INSPECT_EXEC: Self = Self {
        method: "GET",
        fragment: "/exec/exec-1/json",
    };
    pub(crate) const STOP_RUN: Self = Self {
        method: "POST",
        fragment: "/containers/ctr-run/stop",
    };
    pub(crate) const REMOVE_RUN: Self = Self {
        method: "DELETE",
        fragment: "/containers/ctr-run",
    };
    pub(crate) const INSPECT_DAEMON: Self = Self {
        method: "GET",
        fragment: "/containers/test-ctr/json",
    };
}

/// CLI command exercised against the fake engine.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CliCommand {
    /// List managed containers.
    Ps,
    /// Stop the identified container.
    Stop(ContainerId),
    /// Run the default host-mount session.
    Run,
    /// Run the token daemon for the identified container.
    TokenDaemon(ContainerId),
}

impl CliCommand {
    /// Build the CLI argument vector for this command.
    #[must_use]
    pub(crate) fn args(self) -> Vec<String> {
        match self {
            Self::Ps => vec![String::from("ps")],
            Self::Stop(id) => vec![String::from("stop"), String::from(id.text())],
            Self::Run => vec![
                String::from("run"),
                String::from("--repo"),
                String::from("owner/name"),
                String::from("--branch"),
                String::from("main"),
            ],
            Self::TokenDaemon(id) => vec![String::from("token-daemon"), String::from(id.text())],
        }
    }
}

/// Stop behaviour expected for a managed or unmanaged container.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StopTarget {
    /// Managed running container that should stop.
    Managed,
    /// Unmanaged container that should be refused.
    Unmanaged,
}

/// Container used in stop-path tests.
pub(crate) const CTR_STOP: ContainerId = ContainerId("ctr-1");

impl StopTarget {
    /// Build the inspect response for this stop case.
    #[must_use]
    pub(crate) fn inspect_response(self) -> ContainerInspectResponse {
        match self {
            Self::Managed => inspection(CTR_STOP, true, Some(managed_labels()), None),
            Self::Unmanaged => inspection(CTR_STOP, true, None, None),
        }
    }
}

/// Token-daemon refusal case.
#[derive(Debug, Clone, Copy)]
pub(crate) enum DaemonRefusal {
    /// Container without the managed label.
    Unmanaged,
    /// Managed container without the token mount.
    MissingMount,
}

/// Container used in daemon refusal tests.
pub(crate) const CTR_DAEMON: ContainerId = ContainerId("test-ctr");

impl DaemonRefusal {
    /// Build the inspect response for this refusal case.
    #[must_use]
    pub(crate) fn inspect_response(self) -> ContainerInspectResponse {
        match self {
            Self::Unmanaged => inspection(CTR_DAEMON, true, None, None),
            Self::MissingMount => inspection(CTR_DAEMON, true, Some(managed_labels()), None),
        }
    }

    /// Return the error text the CLI should mention.
    #[must_use]
    pub(crate) const fn expected_error(self) -> &'static str {
        match self {
            Self::Unmanaged => "not managed",
            Self::MissingMount => "container.token_mount",
        }
    }
}

/// Build the ownership label map used on managed containers.
fn managed_labels() -> HashMap<String, String> {
    HashMap::from([
        (String::from(MANAGED), String::from("true")),
        (String::from(REPOSITORY), String::from("owner/name")),
        (String::from(BRANCH), String::from("main")),
    ])
}

/// Build an inspect response with the supplied state, labels, and mounts.
fn inspection(
    id: ContainerId,
    running: bool,
    labels: Option<HashMap<String, String>>,
    mounts: Option<Vec<MountPoint>>,
) -> ContainerInspectResponse {
    ContainerInspectResponse {
        id: Some(String::from(id.text())),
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
#[must_use]
pub(crate) fn summary(container: ListedContainer) -> ContainerSummary {
    let name = container.name();
    ContainerSummary {
        id: Some(String::from(container.id().text())),
        names: Some(vec![format!("/{name}")]),
        image: Some(String::from("ghcr.io/example/sandbox:latest")),
        state: Some(ContainerSummaryStateEnum::RUNNING),
        status: Some(String::from("Up 2 minutes")),
        created: Some(container.created()),
        labels: Some(managed_labels()),
        ..ContainerSummary::default()
    }
}

fn write_config_file(dir: &TempDir, contents: &str) -> PathBuf {
    let dir_path = camino::Utf8Path::from_path(dir.path()).expect("temp dir path should be UTF-8");
    let handle = cap_std::fs_utf8::Dir::open_ambient_dir(dir_path, cap_std::ambient_authority())
        .expect("temp dir should open");
    handle
        .write("config.toml", contents.as_bytes())
        .expect("config should be written");
    dir.path().join("config.toml")
}

fn write_host_mount_config(dir: &TempDir, workspace_path: &Utf8Path) -> PathBuf {
    let host_path = workspace_path.as_str();
    let contents = format!(
        "image = \"ghcr.io/example/sandbox:latest\"\n\n[creds]\ncopy_claude = false\n\
         copy_codex = false\n\n[workspace]\nsource = \"host_mount\"\nhost_path = \"{host_path}\"\n\
         container_path = \"/workspace\"\n"
    );
    write_config_file(dir, &contents)
}

/// Write a configuration with complete GitHub App fields and no real key file;
/// the token daemon refuses unmanaged or unmounted targets before loading it.
#[must_use]
pub(crate) fn write_token_daemon_config(dir: &TempDir) -> PathBuf {
    const CONFIG: &str = concat!(
        "[github]\n",
        "app_id = 1\n",
        "installation_id = 2\n",
        "private_key_path = \"/nonexistent/podbot-test.pem\"\n",
    );
    write_config_file(dir, CONFIG)
}

/// Run the binary with isolated host directories and explicit arguments.
#[must_use]
pub(crate) fn run_cli(engine: &FakeEngine, config: Option<&Path>, command: CliCommand) -> Output {
    let home = tempfile::tempdir().expect("home temp dir should be created");
    let runtime = tempfile::tempdir().expect("runtime temp dir should be created");
    let home_path = camino::Utf8Path::from_path(home.path()).expect("home path should be UTF-8");
    let runtime_path =
        camino::Utf8Path::from_path(runtime.path()).expect("runtime path should be UTF-8");
    let mut process = Command::new(env!("CARGO_BIN_EXE_podbot"));
    process
        .env_clear()
        .env("HOME", home_path.as_str())
        .env("XDG_CONFIG_HOME", home_path.as_str())
        .env("XDG_CONFIG_DIRS", home_path.as_str())
        .env("XDG_RUNTIME_DIR", runtime_path.as_str())
        .arg("--engine-socket")
        .arg(engine.socket_uri());
    if let Some(path) = config {
        process.arg("--config").arg(path);
    }
    process.args(command.args());
    process.output().expect("podbot binary should run")
}

/// Return whether the engine recorded the expected request.
#[must_use]
pub(crate) fn requested(engine: &FakeEngine, expected: ExpectedRequest) -> bool {
    engine.requests().iter().any(|request| {
        request.method == expected.method && request.target.contains(expected.fragment)
    })
}

/// Run a host-mount session and return the engine, output, and live host dirs.
#[must_use]
pub(crate) fn run_host_mount_session(
    agent_exit_code: i64,
) -> (FakeEngine, Output, TempDir, TempDir) {
    let workspace = tempfile::tempdir().expect("workspace temp dir should be created");
    let config_dir = tempfile::tempdir().expect("config temp dir should be created");
    let workspace_path =
        camino::Utf8Path::from_path(workspace.path()).expect("workspace path should be UTF-8");
    let config_path = write_host_mount_config(&config_dir, workspace_path);
    let mut engine_config = FakeEngineConfig::new();
    engine_config.agent_exit_code = agent_exit_code;
    let engine = FakeEngine::start(engine_config).expect("fake engine should start");
    let output = run_cli(&engine, Some(config_path.as_path()), CliCommand::Run);
    (engine, output, workspace, config_dir)
}
