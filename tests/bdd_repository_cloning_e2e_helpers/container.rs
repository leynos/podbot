//! Container-fixture wiring for end-to-end repository-cloning scenarios.
//!
//! Resolves a Docker-compatible endpoint through the injected `mockable::Env`,
//! starts an alpine/git container via testcontainers, populates a local bare
//! git server, and exposes a Bollard `Docker` handle that points at the same
//! socket. The container is kept alive for the duration of the scenario by the
//! shared scenario state, and is torn down explicitly through the
//! [`SandboxBundle`] `Drop` implementation when the scenario completes.
//!
//! `testcontainers` reads `DOCKER_HOST` when it constructs its client and
//! exposes no public injection seam. The e2e binary therefore runs these
//! scenarios in a child process whose `DOCKER_HOST` is supplied with
//! `Command::env`; this module never mutates the process environment.

use std::sync::Arc;

use bollard::API_DEFAULT_VERSION;
use bollard::Docker;
use mockable::{DefaultEnv, Env};
use testcontainers::core::WaitFor;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use tokio::runtime::Runtime;

use super::state::{SandboxBundle, StepResult};
use crate::docker_socket::select_docker_host;

const ASKPASS_PATH: &str = "/usr/local/bin/git-askpass";
const WORKSPACE_PATH: &str = "/work";

const SANDBOX_IMAGE: &str = "alpine/git";
const SANDBOX_TAG: &str = "v2.45.2";

const READY_MARKER: &str = "PODBOT_E2E_READY";

const CONNECTION_TIMEOUT_SECS: u64 = 30;

/// Shell script that provisions the in-container git server and the
/// `git-askpass` helper before signalling readiness. Kept in an external
/// fixture (rather than inline `concat!`) so it can be linted with
/// `shellcheck` and edited as ordinary shell.
const SETUP_SCRIPT: &str = include_str!("../fixtures/e2e_sandbox_setup.sh");

/// Resolve the Docker-compatible endpoint from the injected environment.
///
/// The selection policy is pure and receives explicit inputs; this function
/// only reads them through the `mockable::Env` seam.
///
/// # Errors
///
/// Returns an actionable message when no configured host and no available
/// socket can be found.
pub fn resolve_docker_host_endpoint(environment: &dyn Env) -> StepResult<String> {
    let configured_host = environment.string("DOCKER_HOST");
    let runtime_dir = environment.string("XDG_RUNTIME_DIR");

    select_docker_host(configured_host.as_deref(), runtime_dir.as_deref(), |path| {
        path.exists()
    })
}

/// Marker set on the isolated child process that runs one scenario.
const CHILD_MARKER: &str = "PODBOT_E2E_CHILD";

/// Whether this process is the isolated child started for one scenario.
#[must_use]
pub fn is_isolated_child() -> bool {
    DefaultEnv.string(CHILD_MARKER).is_some()
}

/// Re-run the current libtest case in a child process with `DOCKER_HOST`.
///
/// libtest names each test thread after its test, so the current thread name
/// scopes the child to exactly this scenario. The endpoint is resolved through
/// the injected reader and supplied with `Command::env`; the child inherits it
/// before any thread starts.
///
/// # Errors
///
/// Returns an actionable message when the endpoint cannot be resolved, the
/// child cannot start, or the child scenario fails.
pub fn run_scenario_in_child() -> StepResult<()> {
    let endpoint = resolve_docker_host_endpoint(&DefaultEnv)?;
    let test_name = std::thread::current()
        .name()
        .map(str::to_owned)
        .ok_or_else(|| String::from("the e2e scenario must run on a named libtest thread"))?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("cannot locate the e2e test binary: {error}"))?;
    let status = std::process::Command::new(executable)
        .args(["--exact", &test_name, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER, "1")
        .env("DOCKER_HOST", &endpoint)
        .status()
        .map_err(|error| format!("cannot run the e2e child: {error}"))?;

    if status.success() {
        return Ok(());
    }
    Err(format!(
        "the e2e child for {test_name} failed with {status}"
    ))
}

/// Build a Bollard client pointed at the same socket testcontainers uses.
fn connect_bollard(endpoint: &str) -> StepResult<Docker> {
    if let Some(socket_path) = endpoint.strip_prefix("unix://") {
        return Docker::connect_with_socket(
            socket_path,
            CONNECTION_TIMEOUT_SECS,
            API_DEFAULT_VERSION,
        )
        .map_err(|err| format!("connect_with_socket failed: {err}"));
    }
    Docker::connect_with_http(endpoint, CONNECTION_TIMEOUT_SECS, API_DEFAULT_VERSION)
        .map_err(|err| format!("connect_with_http failed: {err}"))
}

/// Start the sandbox container, populate the in-container git server, and
/// return the lifecycle handles bundled together.
///
/// The child process runs this after the parent supplied `DOCKER_HOST` with
/// `Command::env`; [`DefaultEnv`] is the composition-root reader.
pub fn launch_sandbox_bundle() -> StepResult<SandboxBundle> {
    let endpoint = resolve_docker_host_endpoint(&DefaultEnv)?;
    let runtime =
        Arc::new(Runtime::new().map_err(|err| format!("failed to create tokio runtime: {err}"))?);
    let docker = Arc::new(connect_bollard(&endpoint)?);

    let container = runtime
        .block_on(async { start_sandbox_container().await })
        .map_err(|err| format!("failed to start sandbox container: {err}"))?;
    let container_id = container.id().to_owned();

    Ok(SandboxBundle {
        runtime,
        container: Some(container),
        docker,
        container_id,
    })
}

async fn start_sandbox_container() -> StepResult<ContainerAsync<GenericImage>> {
    GenericImage::new(SANDBOX_IMAGE, SANDBOX_TAG)
        .with_entrypoint("sh")
        .with_wait_for(WaitFor::message_on_stdout(READY_MARKER))
        .with_cmd(["-c", SETUP_SCRIPT])
        .start()
        .await
        .map_err(|err| format!("testcontainers start: {err}"))
}

/// Path to the `GIT_ASKPASS` helper inside the sandbox container.
#[must_use]
pub const fn askpass_path() -> &'static str {
    ASKPASS_PATH
}

/// Workspace clone destination inside the sandbox container.
#[must_use]
pub const fn workspace_path() -> &'static str {
    WORKSPACE_PATH
}
