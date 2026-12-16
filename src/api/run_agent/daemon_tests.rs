//! End-to-end lifecycle tests for the token daemon paths.
//!
//! These drive `AgentRunner::run` with a clone workspace and a token daemon
//! that fails, covering the recovered-stop and cleanup cases. They live apart
//! from the main run tests so each module stays within the line limit.

use rstest::rstest;

use std::time::Duration;

use super::run_tests::{expect_create_and_start, run_config, run_request};
use super::tests::support::{Harness, MockTokenClient, server_error};
use super::*;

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
/// rejected, `stop_after_daemon_failure` then removes the container, and that
/// recovery removal completes the recovery. Cancellation on the daemon-failure
/// path is what releases the attached work; the removal is the recovery step
/// the test pins in order.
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

    // The daemon's graceful stop is rejected; the forced recovery removal is
    // what releases the exec. A sequence pins the order, so a run that skipped
    // recovery and went straight to teardown fails instead of passing on an
    // unconstrained mock.
    let mut sequence = mockall::Sequence::new();

    harness
        .lifecycle
        .expect_stop_container()
        .times(1)
        .in_sequence(&mut sequence)
        .returning(|_, _| Box::pin(async { Err(server_error(500)) }));

    let remove_releases = std::sync::Arc::clone(&stopped);
    harness
        .lifecycle
        .expect_remove_container()
        .times(1)
        .in_sequence(&mut sequence)
        .returning(move |_, _| {
            remove_releases.store(true, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });

    // Teardown sees an already-gone container: its stop reports `NotFound` and
    // its own removal still runs, both after recovery.
    harness
        .lifecycle
        .expect_stop_container()
        .times(1)
        .in_sequence(&mut sequence)
        .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
    harness
        .lifecycle
        .expect_remove_container()
        .times(1)
        .in_sequence(&mut sequence)
        .returning(|_, _| Box::pin(async { Err(server_error(404)) }));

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
