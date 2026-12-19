//! Run-level coverage for the successful daemon path and initial-token setup.
//!
//! These scenarios drive the full lifecycle with a clone workspace and a live
//! refresh daemon that does not fail, asserting that the run completes within a
//! bound, the container is torn down once, the initial token reached the store
//! before the container started, and the store is removed. A second group
//! covers an initial token acquisition failure before any container exists.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rstest::rstest;

use super::lifecycle::TEARDOWN_GRACE_SECONDS;
use super::run_tests::{clone_run_config, expect_token_mount, run_request};
use super::tests::support::{Harness, MockTokenClient, created_response, token_store_is_empty};
use super::*;
use crate::error::{GitHubError, PodbotError};

/// A token client that supplies an expired initial token, then leaves every
/// refresh pending until the daemon is asked to stop.
fn stalled_refresh_client() -> MockTokenClient {
    let mut client = MockTokenClient::new();
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                let now = std::time::SystemTime::now();
                crate::github::InstallationAccessToken::from_metadata(
                    String::from("initial-token"),
                    now - Duration::from_secs(7200),
                    now - Duration::from_secs(3600),
                    Duration::from_secs(60),
                )
            })
        });
    client
        .expect_acquire_installation_token()
        .returning(|_, _| {
            Box::pin(std::future::pending::<
                Result<crate::github::InstallationAccessToken, GitHubError>,
            >())
        });
    client
}

/// Expect create and start, recording the mounted token content observed when
/// the container creation request is issued.
fn expect_create_and_start_observing(harness: &mut Harness, observed: Arc<Mutex<Option<String>>>) {
    harness
        .creator
        .expect_create_container()
        .times(1)
        .returning(move |_, body| {
            let token = body
                .host_config
                .as_ref()
                .and_then(|host| host.mounts.as_ref())
                .and_then(|mounts| {
                    mounts.iter().find(|mount| {
                        mount.target.as_deref() == Some(crate::github::CONTAINER_TOKEN_DIR)
                    })
                })
                .and_then(|mount| mount.source.as_deref())
                .and_then(|source| {
                    cap_std::fs_utf8::Dir::open_ambient_dir(source, cap_std::ambient_authority())
                        .ok()
                        .and_then(|dir| dir.read_to_string(crate::github::TOKEN_FILE_NAME).ok())
                });
            *observed
                .lock()
                .expect("observation lock should not be poisoned") = token;
            Box::pin(async { Ok(created_response()) })
        });
    harness
        .lifecycle
        .expect_start_container()
        .withf(|container| container == "ctr")
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
}

/// Expect the clone, branch verification, and agent exec sessions, with the
/// agent reporting `agent_exit`.
fn expect_clone_execs(harness: &mut Harness, agent_exit: i64) {
    harness
        .exec
        .expect_create_exec()
        .times(3)
        .returning(|_, options| {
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
            let exit_code = if exec_id == "agent-exec" {
                agent_exit
            } else {
                0
            };
            Box::pin(async move {
                Ok(bollard::models::ExecInspectResponse {
                    exit_code: Some(exit_code),
                    running: Some(false),
                    ..bollard::models::ExecInspectResponse::default()
                })
            })
        });
}

/// Run `operation` on a worker thread and fail if it does not return in time.
fn run_bounded<T: Send + 'static>(
    limit: Duration,
    operation: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (sender, receiver) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let value = operation();
        assert!(
            sender.send(value).is_ok(),
            "the test receiver should still be listening"
        );
    });
    let value = receiver
        .recv_timeout(limit)
        .expect("the run must return within the bound");
    worker.join().expect("the run worker should not panic");
    value
}

/// A successful agent run with a live daemon returns bounded, keeps the
/// container until teardown, and removes the token store.
#[rstest]
#[case::success(0, CommandOutcome::Success)]
#[case::non_zero_exit(42, CommandOutcome::CommandExit { code: 42 })]
fn daemon_success_path_completes_without_hanging(
    #[case] agent_exit: i64,
    #[case] expected: CommandOutcome,
) {
    let runtime_dir = tempfile::tempdir().expect("temp dir should be created");
    let runtime_path = camino::Utf8Path::from_path(runtime_dir.path())
        .expect("temp path should be UTF-8")
        .to_owned();
    let mut harness = Harness::new();
    harness.use_runtime_dir(&runtime_path);
    harness.use_multi_thread_runtime();
    let observed = Arc::new(Mutex::new(None));
    expect_create_and_start_observing(&mut harness, Arc::clone(&observed));
    expect_token_mount(&mut harness);
    expect_clone_execs(&mut harness, agent_exit);
    // The daemon must not stop the container; only teardown does, once.
    harness
        .lifecycle
        .expect_stop_container()
        .withf(|container, grace| container == "ctr" && *grace == TEARDOWN_GRACE_SECONDS)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    harness
        .lifecycle
        .expect_remove_container()
        .withf(|container, force| container == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    let client = stalled_refresh_client();
    let config = clone_run_config();
    let request = run_request();

    let result = run_bounded(Duration::from_secs(10), move || {
        let runtime_handle = harness.runtime.handle().clone();
        let runner = AgentRunner {
            token_client: Some(&client),
            runtime: &runtime_handle,
            ..harness.runner()
        };
        runner.run(&config, &request)
    });

    assert_eq!(
        result.expect("the run should complete"),
        expected,
        "the agent outcome must map from exit code {agent_exit}"
    );
    assert_eq!(
        observed
            .lock()
            .expect("observation lock should not be poisoned")
            .as_deref(),
        Some("initial-token"),
        "the initial token must be written before the container starts"
    );
    assert!(
        token_store_is_empty(&runtime_path),
        "the token store must be cleaned up after a completed run"
    );
}

/// A failed first token acquisition returns that error before any container
/// is created, leaving no token store behind.
#[rstest]
fn initial_token_failure_aborts_before_container_creation() {
    let runtime_dir = tempfile::tempdir().expect("temp dir should be created");
    let runtime_path = camino::Utf8Path::from_path(runtime_dir.path())
        .expect("temp path should be UTF-8")
        .to_owned();
    let mut harness = Harness::new();
    harness.use_runtime_dir(&runtime_path);
    let mut client = MockTokenClient::new();
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("github unavailable"),
                })
            })
        });
    harness.creator.expect_create_container().times(0);
    harness.lifecycle.expect_start_container().times(0);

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
            Err(PodbotError::GitHub(GitHubError::TokenAcquisitionFailed { ref message }))
                if message == "github unavailable"
        ),
        "the acquisition error must propagate, got {result:?}"
    );
    assert!(
        token_store_is_empty(&runtime_path),
        "no token store may remain after an acquisition failure"
    );
}
