//! End-to-end contract tests for [`AgentRunner::run`].
//!
//! Each test drives the whole lifecycle with injected ports: creation, start,
//! credential and Git-identity no-ops, agent exec, teardown and the outcome
//! mapping. The exec mode is detached so no test touches a real terminal.

use rstest::rstest;

use super::tests::support::{Harness, created_response, server_error};
use super::*;
use crate::api::RunRequest;

use bollard::exec::StartExecResults;
use bollard::models::ExecInspectResponse;

/// Configuration whose credential copy is disabled, so the run never reads
/// the host home directory.
fn run_config() -> AppConfig {
    AppConfig {
        creds: crate::config::CredsConfig {
            copy_claude: false,
            copy_codex: false,
        },
        ..AppConfig::default()
    }
}

fn run_request() -> RunRequest {
    RunRequest::new("owner/name", "main").expect("run request should be valid")
}

/// Expect container creation followed by a successful start.
fn expect_create_and_start(harness: &mut Harness) {
    harness
        .creator
        .expect_create_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(created_response()) }));
    harness
        .lifecycle
        .expect_start_container()
        .withf(|container| container == "ctr")
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
}

/// Expect the detached agent exec to complete with `exit_code`.
fn expect_agent_exit(harness: &mut Harness, exit_code: i64) {
    harness
        .exec
        .expect_start_exec()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(StartExecResults::Detached) }));
    harness.exec.expect_inspect_exec().returning(move |_| {
        Box::pin(async move {
            Ok(ExecInspectResponse {
                exit_code: Some(exit_code),
                running: Some(false),
                ..ExecInspectResponse::default()
            })
        })
    });
}

/// Expect a successful stop and forced removal.
fn expect_teardown(harness: &mut Harness) {
    harness
        .lifecycle
        .expect_stop_container()
        .withf(|container, _| container == "ctr")
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    harness
        .lifecycle
        .expect_remove_container()
        .withf(|container, force| container == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
}

#[rstest]
fn a_successful_run_tears_down_and_reports_success() {
    let mut harness = Harness::new();
    expect_create_and_start(&mut harness);
    expect_agent_exit(&mut harness, 0);
    expect_teardown(&mut harness);
    let runner = harness.runner();

    let outcome = runner
        .run(&run_config(), &run_request())
        .expect("a successful run should return an outcome");

    assert_eq!(outcome, CommandOutcome::Success);
}

#[rstest]
fn a_start_failure_tears_down_and_reports_the_error() {
    let mut harness = Harness::new();
    harness
        .creator
        .expect_create_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(created_response()) }));
    harness
        .lifecycle
        .expect_start_container()
        .returning(|_| Box::pin(async { Err(server_error(500)) }));
    harness
        .lifecycle
        .expect_remove_container()
        .withf(|container, force| container == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    harness.lifecycle.expect_stop_container().times(0);
    let runner = harness.runner();

    let result = runner.run(&run_config(), &run_request());

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::StartFailed { .. }))
        ),
        "expected StartFailed, got {result:?}"
    );
}

#[rstest]
fn a_non_zero_agent_exit_is_reported_after_teardown() {
    let mut harness = Harness::new();
    expect_create_and_start(&mut harness);
    expect_agent_exit(&mut harness, 42);
    expect_teardown(&mut harness);
    let runner = harness.runner();

    let outcome = runner
        .run(&run_config(), &run_request())
        .expect("the sandbox should run to completion");

    assert_eq!(outcome, CommandOutcome::CommandExit { code: 42 });
}
