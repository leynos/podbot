//! Behavioural tests for library boundary stability.
//!
//! These BDD scenarios verify that Podbot can be embedded as a library
//! dependency with a self-contained API surface. Each scenario exercises the
//! public library boundary from a host-application perspective — loading
//! configuration without CLI types, executing commands via the orchestration
//! API, receiving semantic errors, and calling stub orchestration functions.
//!
//! Scenarios are defined in `tests/features/library_boundary.feature` and
//! step definitions live in the `bdd_library_boundary_helpers` module.

#![cfg(feature = "internal")]

mod bdd_library_boundary_helpers;
mod test_utils;

use bdd_library_boundary_helpers::{LibraryBoundaryState, library_boundary_state};
use rstest_bdd_macros::scenario;

#[scenario(
    path = "tests/features/library_boundary.feature",
    name = "Library consumer loads configuration without CLI types"
)]
fn library_loads_config(library_boundary_state: LibraryBoundaryState) {
    let _ = library_boundary_state;
}

#[scenario(
    path = "tests/features/library_boundary.feature",
    name = "Library consumer executes a command via the API"
)]
fn library_exec_command(library_boundary_state: LibraryBoundaryState) {
    let _ = library_boundary_state;
}

#[scenario(
    path = "tests/features/library_boundary.feature",
    name = "Library consumer receives semantic error for exec failure"
)]
fn library_exec_failure(library_boundary_state: LibraryBoundaryState) {
    let _ = library_boundary_state;
}

#[scenario(
    path = "tests/features/library_boundary.feature",
    name = "Library consumer reuses one exec context for repeated commands"
)]
fn library_reuses_exec_context(library_boundary_state: LibraryBoundaryState) {
    let _ = library_boundary_state;
}

#[scenario(
    path = "tests/features/library_boundary.feature",
    name = "Stub orchestration functions return success"
)]
#[cfg(feature = "experimental")]
fn stub_functions_succeed(library_boundary_state: LibraryBoundaryState) {
    let _ = library_boundary_state;
}

/// Deadline for a selected scenario child whose stdin pipe stays open.
const OPEN_STDIN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// Report whether libtest output shows one selected scenario running and passing.
fn child_output_shows_selected_pass(stdout: &str, case_name: &str) -> bool {
    let ran_selected =
        stdout.contains(&format!("test {case_name}")) && stdout.contains("running 1 test");
    ran_selected && stdout.contains("1 passed; 0 failed; 0 ignored")
}

/// Run one library-boundary scenario in a child whose stdin pipe stays open.
///
/// The child proves that attached `ExecContext::exec` calls driven through
/// `with_client_for_tests` never read live host stdin, so the scenario cannot
/// consume runner input or hang at runtime shutdown.
async fn run_scenario_with_open_stdin(case_name: &str) -> Result<(), String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("cannot locate test executable: {error}"))?;
    let mut command = tokio::process::Command::new(executable);
    command
        .args(["--exact", case_name, "--nocapture", "--test-threads=1"])
        .env_remove("PODBOT_DISABLE_STDIN_FORWARDING_FOR_TESTS")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start scenario child {case_name}: {error}"))?;
    let held_stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("scenario child {case_name} has no stdin pipe"))?;
    let output = tokio::time::timeout(OPEN_STDIN_DEADLINE, child.wait_with_output())
        .await
        .map_err(|error| format!("scenario child {case_name} blocked on open stdin: {error}"))?
        .map_err(|error| format!("cannot collect scenario child {case_name}: {error}"))?;
    drop(held_stdin);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format!(
            "scenario child {case_name} failed with {}: {stdout}\n{stderr}",
            output.status
        ));
    }
    if !child_output_shows_selected_pass(&stdout, case_name) {
        return Err(format!(
            "scenario child {case_name} did not run exactly the selected test: {stdout}\n{stderr}"
        ));
    }
    Ok(())
}

/// Attached boundary scenarios must ignore an inherited open stdin pipe.
#[tokio::test(flavor = "current_thread")]
async fn attached_library_scenarios_ignore_open_runner_stdin() {
    for case_name in ["library_exec_command", "library_reuses_exec_context"] {
        if let Err(error) = run_scenario_with_open_stdin(case_name).await {
            panic!("{error}");
        }
    }
}
