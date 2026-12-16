//! End-to-end contract tests for [`AgentRunner::run`].
//!
//! Each test drives the whole lifecycle with injected ports: creation, start,
//! credential and Git-identity no-ops, agent exec, teardown and the outcome
//! mapping. The exec mode is detached so no test touches a real terminal.

use rstest::rstest;

use std::time::Duration;

use super::tests::support::{Harness, MockTokenClient, created_response, server_error};
use super::*;
use crate::api::RunRequest;
use crate::error::ContainerError;

use bollard::exec::{CreateExecResults, StartExecResults};
use bollard::models::ExecInspectResponse;

/// Configuration whose credential copy is disabled, so the run never reads
/// the host home directory.
fn run_config() -> AppConfig {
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

/// A token store in a fresh temporary directory, with an already-expired
/// token written so the daemon refreshes immediately.
/// Expect a clone-workspace run's mount check to pass and the agent exec to
/// complete with `exit_code`.
/// Expect a container whose token directory is mounted, so the mount check
/// succeeds.
fn expect_token_mount(harness: &mut Harness) {
    harness
        .lifecycle
        .expect_inspect_container()
        .times(1)
        .returning(|_| {
            Box::pin(async {
                Ok(bollard::models::ContainerInspectResponse {
                    id: Some(String::from("ctr")),
                    mounts: Some(vec![bollard::models::MountPoint {
                        destination: Some(String::from(crate::github::CONTAINER_TOKEN_DIR)),
                        ..bollard::models::MountPoint::default()
                    }]),
                    ..bollard::models::ContainerInspectResponse::default()
                })
            })
        });
}

/// Expect the exec sessions of a clone run. Clone and branch-verification
/// commands complete at once under their own identifiers, while only the
/// agent's `agent-exec` stays open until `stopped` is set and announces that
/// it has started through `agent_started`.
fn expect_exec_until_stopped(
    harness: &mut Harness,
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    agent_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    harness
        .exec
        .expect_create_exec()
        .times(3)
        .returning(|_, options| {
            // The executable identifies the lifecycle step: only the agent
            // command is the one that must stay pending.
            let executable = options
                .cmd
                .as_ref()
                .and_then(|command| command.first())
                .map_or("agent-exec", String::as_str);
            let exec_id = match executable {
                "git" => String::from("clone-exec"),
                "sh" => String::from("verify-exec"),
                _ => String::from("agent-exec"),
            };
            Box::pin(async move { Ok(bollard::exec::CreateExecResults { id: exec_id }) })
        });
    harness
        .exec
        .expect_start_exec()
        .times(3)
        .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
    harness
        .exec
        .expect_inspect_exec()
        .returning(move |exec_id| {
            let is_agent = exec_id == "agent-exec";
            let started = std::sync::Arc::clone(&agent_started);
            let flag = std::sync::Arc::clone(&stopped);
            Box::pin(async move {
                if is_agent {
                    started.store(true, std::sync::atomic::Ordering::SeqCst);
                    wait_for_flag(&flag).await;
                }
                Ok(completed_exec())
            })
        });
}

/// Block until `flag` is set.
async fn wait_for_flag(flag: &std::sync::atomic::AtomicBool) {
    while !flag.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A completed exec inspection result.
fn completed_exec() -> bollard::models::ExecInspectResponse {
    bollard::models::ExecInspectResponse {
        exit_code: Some(0),
        running: Some(false),
        ..bollard::models::ExecInspectResponse::default()
    }
}

/// Expect the daemon stop that releases the work, then teardown's stop and
/// removal.
fn expect_daemon_stop_then_teardown(
    harness: &mut Harness,
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    harness
        .lifecycle
        .expect_stop_container()
        .times(2)
        .returning(move |_, _| {
            stopped.store(true, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });
    harness
        .lifecycle
        .expect_remove_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
}

/// A token client that returns an already-expired first token, then fails
/// every later refresh once `agent_started` is set.
///
/// Gating the failures keeps the daemon alive while the clone and branch
/// verification run, so the failure lands after the agent exec is pending
/// rather than before it starts.
fn failing_refresh_client(
    agent_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> MockTokenClient {
    let mut client = MockTokenClient::new();
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| {
            let now = std::time::SystemTime::now();
            Box::pin(async move {
                crate::github::InstallationAccessToken::from_metadata(
                    String::from("initial"),
                    now - Duration::from_secs(7200),
                    now - Duration::from_secs(3600),
                    Duration::from_secs(60),
                )
            })
        });
    client
        .expect_acquire_installation_token()
        .returning(move |_, _| {
            let started = std::sync::Arc::clone(&agent_started);
            Box::pin(async move {
                wait_for_flag(&started).await;
                Err(crate::error::GitHubError::TokenAcquisitionFailed {
                    message: String::from("github unavailable"),
                })
            })
        });
    client
}

/// A configuration that needs a GitHub token and clones into the workspace.
fn clone_run_config() -> AppConfig {
    let mut config = run_config();
    config.workspace.source = crate::config::WorkspaceSource::GithubClone;
    config.github = crate::config::GitHubConfig {
        app_id: Some(1),
        installation_id: Some(42),
        private_key_path: Some(camino::Utf8PathBuf::from("/keys/app.pem")),
    };
    config
}

#[rstest]
fn a_daemon_failure_stops_the_sandbox_and_propagates() {
    let runtime_dir = tempfile::tempdir().expect("temp dir should be created");
    let runtime_path =
        camino::Utf8Path::from_path(runtime_dir.path()).expect("temp path should be UTF-8");
    let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let agent_started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut harness = Harness::new();
    harness.use_runtime_dir(runtime_path);
    harness.use_multi_thread_runtime();
    expect_create_and_start(&mut harness);
    expect_token_mount(&mut harness);
    expect_exec_until_stopped(
        &mut harness,
        std::sync::Arc::clone(&stopped),
        std::sync::Arc::clone(&agent_started),
    );
    expect_daemon_stop_then_teardown(&mut harness, std::sync::Arc::clone(&stopped));
    let client = failing_refresh_client(agent_started);
    let runtime_handle = harness.runtime.handle().clone();
    let runner = AgentRunner {
        token_client: Some(&client),
        runtime: &runtime_handle,
        ..harness.runner()
    };

    let result = runner.run(&clone_run_config(), &run_request());

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(
                crate::error::GitHubError::DaemonFailed { .. }
            ))
        ),
        "a daemon failure must propagate, got {result:?}"
    );
    let root = cap_std::fs_utf8::Dir::open_ambient_dir(runtime_path, cap_std::ambient_authority())
        .expect("the runtime directory should open");
    let remaining: Vec<_> = root
        .read_dir("podbot")
        .expect("the podbot root should exist")
        .collect();
    assert!(
        remaining.is_empty(),
        "the session token store must be cleaned up after a daemon failure"
    );
}

/// A failed graceful stop is recovered by a forced removal, which releases the
/// attached exec, and the daemon error still reaches the caller.
///
/// This is the path the "stop fails" branch exists for: the first stop is
/// rejected, `stop_after_daemon_failure` then removes the container, and the
/// removal — not the stop — is what unblocks `work()`.
#[rstest]
fn a_failed_stop_is_recovered_by_removal_and_propagates() {
    let runtime_dir = tempfile::tempdir().expect("temp dir should be created");
    let runtime_path =
        camino::Utf8Path::from_path(runtime_dir.path()).expect("temp path should be UTF-8");
    let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let agent_started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut harness = Harness::new();
    harness.use_runtime_dir(runtime_path);
    harness.use_multi_thread_runtime();
    expect_create_and_start(&mut harness);
    expect_token_mount(&mut harness);
    expect_exec_until_stopped(
        &mut harness,
        std::sync::Arc::clone(&stopped),
        std::sync::Arc::clone(&agent_started),
    );

    // The daemon's graceful stop is rejected; only the forced removal releases
    // the exec. Teardown then sees an already-gone container.
    let remove_releases = std::sync::Arc::clone(&stopped);
    harness
        .lifecycle
        .expect_stop_container()
        .returning(move |_, _| Box::pin(async { Err(server_error(500)) }));
    harness
        .lifecycle
        .expect_remove_container()
        .returning(move |_, _| {
            remove_releases.store(true, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });

    let client = failing_refresh_client(agent_started);
    let runtime_handle = harness.runtime.handle().clone();
    let runner = AgentRunner {
        token_client: Some(&client),
        runtime: &runtime_handle,
        ..harness.runner()
    };

    let result = runner.run(&clone_run_config(), &run_request());

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(
                crate::error::GitHubError::DaemonFailed { .. }
            ))
        ),
        "the daemon failure must propagate after a failed stop, got {result:?}"
    );
}
