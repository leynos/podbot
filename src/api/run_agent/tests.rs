//! Unit tests for the agent lifecycle.
//!
//! These tests exercise the lifecycle decisions that do not require a live
//! engine: start-failure cleanup, teardown tolerance, the credential no-op,
//! and the token-daemon failure path. Every port is a `mockall` double, so no
//! container, GitHub client, or host command is touched.

use std::io;
use std::process::Output;
use std::time::Duration;

use bollard::models::ContainerCreateResponse;
use mockable::{DefaultClock, MockEnv};
use mockall::mock;
use rstest::{fixture, rstest};

use super::daemon::{DaemonGuard, react_to_daemon_result, report_daemon_outcome};
use super::*;
use crate::api::{BranchName, RepositoryRef, WorkspacePath};
use crate::engine::{ContainerSecurityOptions, CreateContainerRequest};
use crate::error::GitHubError;

mock! {
    Creator {}
    impl ContainerCreator for Creator {
        fn create_container(
            &self,
            options: Option<bollard::query_parameters::CreateContainerOptions>,
            config: bollard::models::ContainerCreateBody,
        ) -> crate::engine::CreateContainerFuture<'_>;
    }

    Lifecycle {}
    impl ContainerLifecycleClient for Lifecycle {
        fn start_container(&self, container_id: &str) -> crate::engine::StartContainerFuture<'_>;
        fn stop_container(
            &self,
            container_id: &str,
            grace_seconds: i32,
        ) -> crate::engine::StopContainerFuture<'_>;
        fn remove_container(
            &self,
            container_id: &str,
            force: bool,
        ) -> crate::engine::RemoveContainerFuture<'_>;
        fn inspect_container(
            &self,
            container_id: &str,
        ) -> crate::engine::InspectContainerFuture<'_>;
        fn list_containers(
            &self,
            label_filter: &str,
        ) -> crate::engine::ListContainersFuture<'_>;
    }

    Exec {}
    impl ContainerExecClient for Exec {
        fn create_exec(
            &self,
            container_id: &str,
            options: bollard::exec::CreateExecOptions<String>,
        ) -> crate::engine::CreateExecFuture<'_>;
        fn start_exec(
            &self,
            exec_id: &str,
            options: Option<bollard::exec::StartExecOptions>,
        ) -> crate::engine::StartExecFuture<'_>;
        fn inspect_exec(&self, exec_id: &str) -> crate::engine::InspectExecFuture<'_>;
        fn resize_exec(
            &self,
            exec_id: &str,
            options: bollard::exec::ResizeExecOptions,
        ) -> crate::engine::ResizeExecFuture<'_>;
    }

    Uploader {}
    impl ContainerUploader for Uploader {
        fn upload_to_container(
            &self,
            container_id: &str,
            options: Option<bollard::query_parameters::UploadToContainerOptions>,
            archive_bytes: Vec<u8>,
        ) -> crate::engine::UploadToContainerFuture<'_>;
    }

    HostRunner {}
    impl HostCommandRunner for HostRunner {
        fn run_command(&self, program: &str, args: &[&str]) -> io::Result<Output>;
    }

    TokenClient {}
    impl GitHubInstallationTokenClient for TokenClient {
        fn acquire_installation_token(
            &self,
            installation_id: u64,
            expiry_buffer: Duration,
        ) -> crate::github::BoxFuture<'_, Result<InstallationAccessToken, GitHubError>>;
    }
}

#[fixture]
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime should build")
}

fn run_plan() -> RunPlan {
    RunPlan {
        session_id: String::from("session-1"),
        container_name: String::from("podbot-session-1"),
        create_request: CreateContainerRequest::new(
            "ghcr.io/example/sandbox:latest",
            ContainerSecurityOptions::default(),
        )
        .expect("request construction should succeed"),
        workspace_path: WorkspacePath::parse("/workspace/owner/name")
            .expect("workspace path should be valid"),
        repository: RepositoryRef::parse("owner/name").expect("repository should be valid"),
        branch: BranchName::parse("main").expect("branch should be valid"),
        askpass_path: crate::api::AskpassPath::parse("/usr/local/bin/git-askpass")
            .expect("askpass path should be valid"),
        token_store: None,
        installation_id: None,
    }
}

fn server_error(status_code: u16) -> bollard::errors::Error {
    bollard::errors::Error::DockerResponseServerError {
        status_code,
        message: String::from("engine rejected request"),
    }
}

fn created_response() -> ContainerCreateResponse {
    ContainerCreateResponse {
        id: String::from("ctr"),
        warnings: Vec::new(),
    }
}

#[rstest]
fn start_failure_removes_the_created_container(runtime: tokio::runtime::Runtime) {
    let mut creator = MockCreator::new();
    creator
        .expect_create_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(created_response()) }));
    let mut lifecycle = MockLifecycle::new();
    lifecycle
        .expect_start_container()
        .withf(|container_id| container_id == "ctr")
        .times(1)
        .returning(|_| Box::pin(async { Err(server_error(500)) }));
    lifecycle
        .expect_remove_container()
        .withf(|container_id, force| container_id == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    let exec = MockExec::new();
    let uploader = MockUploader::new();
    let host_runner = MockHostRunner::new();
    let env = MockEnv::new();
    let clock = DefaultClock;
    let runner = AgentRunner {
        creator: &creator,
        lifecycle: &lifecycle,
        exec: &exec,
        uploader: &uploader,
        host_runner: &host_runner,
        token_client: None::<&MockTokenClient>,
        clock: &clock,
        env: &env,
        runtime: runtime.handle(),
    };

    let result = runner.create_and_start(&run_plan());

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::StartFailed { .. }))
        ),
        "expected StartFailed, got {result:?}"
    );
}

#[rstest]
fn teardown_tolerates_an_already_absent_container(runtime: tokio::runtime::Runtime) {
    let creator = MockCreator::new();
    let mut lifecycle = MockLifecycle::new();
    lifecycle
        .expect_stop_container()
        .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
    lifecycle
        .expect_remove_container()
        .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
    let exec = MockExec::new();
    let uploader = MockUploader::new();
    let host_runner = MockHostRunner::new();
    let env = MockEnv::new();
    let clock = DefaultClock;
    let runner = AgentRunner {
        creator: &creator,
        lifecycle: &lifecycle,
        exec: &exec,
        uploader: &uploader,
        host_runner: &host_runner,
        token_client: None::<&MockTokenClient>,
        clock: &clock,
        env: &env,
        runtime: runtime.handle(),
    };

    runner
        .teardown("ctr")
        .expect("a missing container should not fail teardown");
}

#[rstest]
fn teardown_reports_a_stop_failure(runtime: tokio::runtime::Runtime) {
    let creator = MockCreator::new();
    let mut lifecycle = MockLifecycle::new();
    lifecycle
        .expect_stop_container()
        .returning(|_, _| Box::pin(async { Err(server_error(500)) }));
    lifecycle
        .expect_remove_container()
        .returning(|_, _| Box::pin(async { Ok(()) }));
    let exec = MockExec::new();
    let uploader = MockUploader::new();
    let host_runner = MockHostRunner::new();
    let env = MockEnv::new();
    let clock = DefaultClock;
    let runner = AgentRunner {
        creator: &creator,
        lifecycle: &lifecycle,
        exec: &exec,
        uploader: &uploader,
        host_runner: &host_runner,
        token_client: None::<&MockTokenClient>,
        clock: &clock,
        env: &env,
        runtime: runtime.handle(),
    };

    let result = runner.teardown("ctr");

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::StopFailed { .. }))
        ),
        "expected StopFailed, got {result:?}"
    );
}

#[rstest]
fn credential_copy_is_a_noop_when_both_toggles_are_disabled(runtime: tokio::runtime::Runtime) {
    let creator = MockCreator::new();
    let lifecycle = MockLifecycle::new();
    let exec = MockExec::new();
    let uploader = MockUploader::new();
    let host_runner = MockHostRunner::new();
    // No expectations: resolving HOME or uploading would panic the mock.
    let env = MockEnv::new();
    let clock = DefaultClock;
    let runner = AgentRunner {
        creator: &creator,
        lifecycle: &lifecycle,
        exec: &exec,
        uploader: &uploader,
        host_runner: &host_runner,
        token_client: None::<&MockTokenClient>,
        clock: &clock,
        env: &env,
        runtime: runtime.handle(),
    };
    let config = AppConfig {
        creds: crate::config::CredsConfig {
            copy_claude: false,
            copy_codex: false,
        },
        ..AppConfig::default()
    };

    runner
        .upload_credentials(&config, "ctr")
        .expect("disabled credential copying should succeed without HOME");
}

#[rstest]
fn daemon_failure_stops_the_sandbox(runtime: tokio::runtime::Runtime) {
    let mut lifecycle = MockLifecycle::new();
    lifecycle
        .expect_stop_container()
        .withf(|container_id, grace| container_id == "ctr" && *grace == TEARDOWN_GRACE_SECONDS)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    let failure = PodbotError::from(GitHubError::DaemonFailed {
        message: String::from("out of retries"),
    });

    react_to_daemon_result(&Err(failure), runtime.handle(), &lifecycle, "ctr");
}

#[rstest]
fn daemon_success_leaves_the_sandbox_running(runtime: tokio::runtime::Runtime) {
    let mut lifecycle = MockLifecycle::new();
    lifecycle.expect_stop_container().times(0);

    react_to_daemon_result(&Ok(()), runtime.handle(), &lifecycle, "ctr");
}

#[rstest]
fn daemon_failure_outranks_the_work_error() {
    let failure = PodbotError::from(GitHubError::DaemonFailed {
        message: String::from("out of retries"),
    });
    let work_error = PodbotError::from(ContainerError::ExecFailed {
        container_id: String::from("ctr"),
        message: String::from("exec ended"),
    });

    let result = report_daemon_outcome(Err(work_error), Err(failure));

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "expected the daemon failure, got {result:?}"
    );
}

#[rstest]
fn daemon_success_returns_the_work_outcome() {
    let result = report_daemon_outcome(Ok(CommandOutcome::Success), Ok(()));

    assert_eq!(
        result.expect("successful work should pass through"),
        CommandOutcome::Success
    );
}

#[rstest]
fn dropping_the_guard_signals_shutdown() {
    let shutdown = DaemonShutdown::new();
    let signal = shutdown.subscribe();

    {
        let _guard = DaemonGuard::new(shutdown.clone());
    }

    assert!(
        signal.is_shutdown(),
        "dropping the guard should stop the daemon"
    );
}
