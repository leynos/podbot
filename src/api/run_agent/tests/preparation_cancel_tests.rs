//! Daemon-failure cancellation coverage for preparation steps.
//!
//! Credential upload and Git identity run inside the daemon's work closure.
//! When the refresh daemon fails while either request is pending, the
//! cancellation token must release the request so the daemon error reaches the
//! caller and teardown still runs.

use std::io;
use std::process::Output;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use camino::Utf8Path;
use rstest::rstest;

use super::super::AgentRunner;
use super::super::run_tests::{
    clone_run_config, expect_create_and_start, expect_token_mount, run_request,
};
use super::support::{
    Harness, expect_daemon_stop_then_teardown, failing_refresh_client, run_bounded,
    runtime_env_with_home, token_store_is_empty,
};
use crate::engine::{ExecMode, HostCommandRunner};
use crate::error::{GitHubError, PodbotError};

/// Host runner that reports a complete Git identity.
struct StaticHostRunner;

impl HostCommandRunner for StaticHostRunner {
    fn run_command(&self, _program: &str, args: &[&str]) -> io::Result<Output> {
        let value = if args.contains(&"user.name") {
            "Alice\n"
        } else if args.contains(&"user.email") {
            "alice@example.com\n"
        } else {
            return Err(io::Error::other("unexpected host command"));
        };
        Ok(crate::engine::test_helpers::success_output(value))
    }
}

fn write_claude_credentials(host_home: &Utf8Path) {
    let claude_dir = host_home.join(".claude");
    cap_std::fs_utf8::Dir::create_ambient_dir_all(&claude_dir, cap_std::ambient_authority())
        .expect("claude credential directory should be created");
    let dir = cap_std::fs_utf8::Dir::open_ambient_dir(&claude_dir, cap_std::ambient_authority())
        .expect("claude credential directory should open");
    dir.write("settings.json", b"{}\n")
        .expect("credential file should be written");
}

#[rstest]
fn daemon_failure_cancels_a_pending_credential_upload() {
    let runtime_dir = tempfile::tempdir().expect("runtime temp dir should be created");
    let home_dir = tempfile::tempdir().expect("home temp dir should be created");
    let runtime_path =
        Utf8Path::from_path(runtime_dir.path()).expect("runtime path should be UTF-8");
    let home_path = Utf8Path::from_path(home_dir.path()).expect("home path should be UTF-8");
    write_claude_credentials(home_path);
    let mut harness = Harness::new();
    harness.use_runtime_dir(runtime_path);
    harness.use_multi_thread_runtime();
    harness.env = runtime_env_with_home(runtime_path.as_str(), home_path.as_str());
    let mut config = clone_run_config();
    config.creds.copy_claude = true;
    expect_create_and_start(&mut harness);
    expect_token_mount(&mut harness);
    let upload_started = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&upload_started);
    harness
        .uploader
        .expect_upload_to_container()
        .times(1)
        .returning(move |_, _, _| {
            flag.store(true, Ordering::SeqCst);
            Box::pin(std::future::pending::<Result<(), bollard::errors::Error>>())
        });
    harness.exec.expect_create_exec().times(0);
    let stopped = Arc::new(AtomicBool::new(false));
    expect_daemon_stop_then_teardown(&mut harness, Arc::clone(&stopped));
    let client = failing_refresh_client(upload_started);

    let result = run_bounded(Duration::from_secs(30), move || {
        let runtime_handle = harness.runtime.handle().clone();
        let runner = AgentRunner {
            token_client: Some(&client),
            runtime: &runtime_handle,
            ..harness.runner()
        };
        runner.run(&config, &run_request())
    });

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "a pending upload must be cancelled so the daemon failure propagates, got {result:?}"
    );
    assert!(
        token_store_is_empty(runtime_path),
        "the token store must be cleaned up after a daemon-cancelled upload"
    );
}

/// Expect the first `git config` exec to remain pending on inspection,
/// announcing its start through `started`.
fn expect_pending_git_config_exec(harness: &mut Harness, started: Arc<AtomicBool>) {
    harness
        .exec
        .expect_create_exec()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                Ok(bollard::exec::CreateExecResults {
                    id: String::from("git-config-exec"),
                })
            })
        });
    harness
        .exec
        .expect_start_exec()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
    harness
        .exec
        .expect_inspect_exec()
        .times(1)
        .returning(move |exec_id| {
            assert_eq!(exec_id, "git-config-exec");
            started.store(true, Ordering::SeqCst);
            Box::pin(std::future::pending::<
                Result<bollard::models::ExecInspectResponse, bollard::errors::Error>,
            >())
        });
}

#[rstest]
fn daemon_failure_cancels_a_pending_git_config_exec() {
    let runtime_dir = tempfile::tempdir().expect("runtime temp dir should be created");
    let runtime_path =
        Utf8Path::from_path(runtime_dir.path()).expect("runtime path should be UTF-8");
    let mut harness = Harness::new();
    harness.use_runtime_dir(runtime_path);
    harness.use_multi_thread_runtime();
    expect_create_and_start(&mut harness);
    expect_token_mount(&mut harness);
    let git_started = Arc::new(AtomicBool::new(false));
    expect_pending_git_config_exec(&mut harness, Arc::clone(&git_started));
    let stopped = Arc::new(AtomicBool::new(false));
    expect_daemon_stop_then_teardown(&mut harness, Arc::clone(&stopped));
    let client = failing_refresh_client(git_started);
    let host_runner = StaticHostRunner;
    let config = clone_run_config();

    let result = run_bounded(Duration::from_secs(30), move || {
        let runtime_handle = harness.runtime.handle().clone();
        let runner = AgentRunner {
            creator: &harness.creator,
            lifecycle: &harness.lifecycle,
            exec: &harness.exec,
            uploader: &harness.uploader,
            host_runner: &host_runner,
            token_client: Some(&client),
            clock: &harness.clock,
            env: &harness.env,
            runtime: &runtime_handle,
            exec_mode: ExecMode::Detached,
        };
        runner.run(&config, &run_request())
    });

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "a pending git config exec must be cancelled so the daemon failure propagates, got {result:?}"
    );
    assert!(
        token_store_is_empty(runtime_path),
        "the token store must be cleaned up after a daemon-cancelled git config"
    );
}
