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

use std::io::Write as _;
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

/// Line emitted by a scenario's final step, proving it did not skip.
pub const COMPLETION_MARKER: &str = "PODBOT_E2E_SCENARIO_COMPLETE";

/// Whether this process is the isolated child started for the scenarios.
#[must_use]
pub fn is_isolated_child() -> bool {
    DefaultEnv.string(CHILD_MARKER).is_some()
}

/// Emit the completion marker consumed by the parent's child verification.
///
/// The marker proves the scenario reached its final step instead of skipping
/// or being filtered out.
///
/// # Errors
///
/// Returns an error when writing to standard output fails.
pub fn complete_scenario() -> StepResult<()> {
    writeln!(std::io::stdout(), "{COMPLETION_MARKER}")
        .map_err(|error| format!("cannot report e2e scenario completion: {error}"))
}

/// Run the selected scenario in a child process with `DOCKER_HOST`.
///
/// The endpoint is resolved through the injected reader and supplied with
/// `Command::env`; the child inherits it before any thread starts. The parent
/// verifies the exact selected test line, a clean one-test summary, and the
/// completion marker, so a zero-test filter, a skipped child, or a failed
/// child cannot masquerade as success.
///
/// # Errors
///
/// Returns an actionable message when the endpoint cannot be resolved, the
/// child cannot start, or the child does not complete the selected scenario.
pub fn run_scenario_in_child(selector: &str) -> StepResult<()> {
    let endpoint = resolve_docker_host_endpoint(&DefaultEnv)?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("cannot locate the e2e test binary: {error}"))?;
    let output = std::process::Command::new(executable)
        .args(["--exact", selector, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER, "1")
        .env("DOCKER_HOST", &endpoint)
        .output()
        .map_err(|error| format!("cannot run the e2e child: {error}"))?;

    verify_child_run(
        selector,
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

/// Require the child to have run the selected scenario to completion.
fn verify_child_run(selector: &str, success: bool, stdout: &str, stderr: &str) -> StepResult<()> {
    let selected_line = format!("test {selector} ...");
    let ran_selected = stdout.lines().any(|line| line.starts_with(&selected_line));
    let one_passed = stdout
        .lines()
        .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"));
    let completions = stdout.matches(COMPLETION_MARKER).count();

    let exited = success && ran_selected;
    let passed = exited && one_passed;
    let complete = passed && completions == 1;

    if complete {
        return Ok(());
    }

    Err(format!(
        "the e2e child did not complete {selector} \
         (success={success}, ran_selected={ran_selected}, \
         one_passed={one_passed}, completion_markers={completions}):\n\
         stdout:\n{stdout}\nstderr:\n{stderr}"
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

#[cfg(test)]
mod tests {
    //! Unit tests for the child-run verification boundary.

    use proptest::prelude::*;
    use rstest::rstest;

    use super::*;

    const SELECTED: &str = "repository_clone_succeeds_against_a_real_container";

    fn report(completions: usize, body: &str) -> String {
        let marker = format!("{COMPLETION_MARKER}\n");
        format!("{}{body}\n", marker.repeat(completions))
    }

    #[rstest]
    #[case::completed(
        true,
        concat!(
            "test repository_clone_succeeds_against_a_real_container ... ok\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; ",
            "10 filtered out; finished in 22.0s",
        ),
        1,
        true
    )]
    #[case::two_markers(
        true,
        concat!(
            "test repository_clone_succeeds_against_a_real_container ... ok\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; ",
            "10 filtered out; finished in 22.0s",
        ),
        2,
        false
    )]
    #[case::missing_marker(
        true,
        concat!(
            "test repository_clone_succeeds_against_a_real_container ... ok\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; ",
            "10 filtered out; finished in 22.0s",
        ),
        0,
        false
    )]
    #[case::zero_selected(
        true,
        concat!(
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; ",
            "11 filtered out; finished in 0.0s",
        ),
        0,
        false
    )]
    #[case::skipped_child(
        true,
        concat!(
            "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; ",
            "10 filtered out; finished in 0.0s",
        ),
        0,
        false
    )]
    #[case::failing_child(
        false,
        concat!(
            "test repository_clone_succeeds_against_a_real_container ... FAILED\n",
            "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; ",
            "10 filtered out; finished in 12.0s",
        ),
        0,
        false
    )]
    #[case::wrong_scenario(
        true,
        concat!(
            "test clone_exec_failure_is_reported_against_a_real_container ... ok\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; ",
            "10 filtered out; finished in 11.0s",
        ),
        1,
        false
    )]
    fn verification_accepts_only_the_selected_completed_child(
        #[case] success: bool,
        #[case] body: &str,
        #[case] completions: usize,
        #[case] expected_ok: bool,
    ) {
        let stdout = report(completions, body);

        let result = verify_child_run(SELECTED, success, &stdout, "");

        assert_eq!(result.is_ok(), expected_ok, "{result:?}");
    }

    proptest! {
        #[test]
        fn verification_accepts_exactly_one_completion_marker(
            success in any::<bool>(),
            selected_line in any::<bool>(),
            one_test_summary in any::<bool>(),
            completions in 0usize..=4,
        ) {
            let test_line = if selected_line {
                "test repository_clone_succeeds_against_a_real_container ... ok\n"
            } else {
                "test clone_exec_failure_is_reported_against_a_real_container ... ok\n"
            };
            let summary = if one_test_summary {
                "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 10 filtered out"
            } else {
                "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out"
            };
            let stdout = report(completions, &format!("{test_line}{summary}"));

            let output_clean = success && selected_line;
            let passed_once = one_test_summary && completions == 1;
            let expected = output_clean && passed_once;

            prop_assert_eq!(
                verify_child_run(SELECTED, success, &stdout, "").is_ok(),
                expected,
                "stdout: {}",
                stdout
            );
        }
    }
}
