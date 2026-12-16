//! End-to-end contract tests for [`AgentRunner::run`].
//!
//! Each test drives the whole lifecycle with injected ports: creation, start,
//! credential and Git-identity no-ops, agent exec, teardown and the outcome
//! mapping. The exec mode is detached so no test touches a real terminal.

use rstest::rstest;

use super::tests::support::{Harness, created_response, server_error};
use super::*;
use crate::api::RunRequest;
use crate::error::ContainerError;

use bollard::exec::{CreateExecResults, StartExecResults};
use bollard::models::ExecInspectResponse;

/// Configuration whose credential copy is disabled, so the run never reads
/// the host home directory.
pub(super) fn run_config() -> AppConfig {
    AppConfig {
        image: Some(String::from("podbot-sandbox:latest")),
        creds: crate::config::CredsConfig {
            copy_claude: false,
            copy_codex: false,
        },
        workspace: crate::config::WorkspaceConfig {
            source: crate::config::WorkspaceSource::HostMount,
            host_path: Some(camino::Utf8PathBuf::from("/tmp/podbot-workspace")),
            container_path: Some(camino::Utf8PathBuf::from("/workspace")),
            ..crate::config::WorkspaceConfig::default()
        },
        ..AppConfig::default()
    }
}

pub(super) fn run_request() -> RunRequest {
    RunRequest::new("owner/name", "main").expect("run request should be valid")
}

/// Expect container creation followed by a successful start.
pub(super) fn expect_create_and_start(harness: &mut Harness) {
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
        .expect_create_exec()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                Ok(CreateExecResults {
                    id: String::from("exec-1"),
                })
            })
        });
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

/// Expected outcome for one end-to-end run scenario.
enum Scenario {
    Success,
    StartFailure,
    AgentExit(i64),
}

#[rstest]
#[case::success(Scenario::Success)]
#[case::start_failure(Scenario::StartFailure)]
#[case::non_zero_agent_exit(Scenario::AgentExit(42))]
fn run_drives_the_lifecycle_and_maps_the_outcome(#[case] scenario: Scenario) {
    let mut harness = Harness::new();
    let mut expected = CommandOutcome::Success;

    match scenario {
        Scenario::Success | Scenario::AgentExit(_) => {
            expect_create_and_start(&mut harness);
            let exit_code = match scenario {
                Scenario::AgentExit(code) => code,
                _ => 0,
            };
            expect_agent_exit(&mut harness, exit_code);
            expect_teardown(&mut harness);
            if exit_code != 0 {
                expected = CommandOutcome::CommandExit { code: exit_code };
            }
        }
        Scenario::StartFailure => {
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
        }
    }

    let result = harness.runner().run(&run_config(), &run_request());

    match scenario {
        Scenario::StartFailure => assert!(
            matches!(
                result,
                Err(PodbotError::Container(ContainerError::StartFailed { .. }))
            ),
            "expected StartFailed, got {result:?}"
        ),
        _ => assert_eq!(result.expect("the run should complete"), expected),
    }
}
