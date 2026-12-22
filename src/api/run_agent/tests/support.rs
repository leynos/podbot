//! Shared test doubles for the agent lifecycle.
//!
//! The `mock!` types cannot be re-exported across modules, so every port
//! double, the harness that owns them, and the common fixtures live here and
//! are used by both the lifecycle and end-to-end run tests.

use std::io;
use std::process::Output;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use bollard::models::ContainerCreateResponse;
use mockable::{DefaultClock, MockEnv};
use mockall::mock;
use rstest::fixture;

use super::super::*;
use crate::api::{BranchName, RepositoryRef, WorkspacePath};
use crate::engine::{ContainerSecurityOptions, CreateContainerRequest};
use crate::error::GitHubError;

mock! {
    pub Creator {}
    impl ContainerCreator for Creator {
        fn create_container(
            &self,
            options: Option<bollard::query_parameters::CreateContainerOptions>,
            config: bollard::models::ContainerCreateBody,
        ) -> crate::engine::CreateContainerFuture<'_>;
    }
}

mock! {
    pub Lifecycle {}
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
}

mock! {
    pub Exec {}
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
}

mock! {
    pub Uploader {}
    impl ContainerUploader for Uploader {
        fn upload_to_container(
            &self,
            container_id: &str,
            options: Option<bollard::query_parameters::UploadToContainerOptions>,
            archive_bytes: Vec<u8>,
        ) -> crate::engine::UploadToContainerFuture<'_>;
    }
}

/// Host command runner that fails if the lifecycle asks it to run anything.
pub struct StubHostRunner;

impl HostCommandRunner for StubHostRunner {
    fn run_command(&self, _program: &str, _args: &[&str]) -> io::Result<Output> {
        Err(io::Error::other("unexpected host command"))
    }
}

mock! {
    pub TokenClient {}
    impl GitHubInstallationTokenClient for TokenClient {
        fn acquire_installation_token(
            &self,
            installation_id: u64,
            expiry_buffer: Duration,
        ) -> crate::github::BoxFuture<'_, Result<InstallationAccessToken, GitHubError>>;
    }
}

/// Mock ports and a current-thread runtime shared by every scenario.
pub struct Harness {
    pub creator: MockCreator,
    pub lifecycle: MockLifecycle,
    pub exec: MockExec,
    pub uploader: MockUploader,
    pub host_runner: StubHostRunner,
    pub env: MockEnv,
    pub clock: DefaultClock,
    pub runtime: tokio::runtime::Runtime,
}

impl Harness {
    pub fn new() -> Self {
        Self {
            creator: MockCreator::new(),
            lifecycle: MockLifecycle::new(),
            exec: MockExec::new(),
            uploader: MockUploader::new(),
            host_runner: StubHostRunner,
            env: runtime_env(),
            clock: DefaultClock,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime should build"),
        }
    }

    /// Point the environment's runtime directory at `runtime_dir`, so a clone
    /// plan's token store lands there.
    pub fn use_runtime_dir(&mut self, runtime_dir: &camino::Utf8Path) {
        self.env = runtime_env_at(runtime_dir.as_str());
    }

    /// Switch to a multi-thread runtime, matching production.
    ///
    /// A current-thread runtime deadlocks when the refresh daemon blocks on
    /// an engine call through a handle to that same runtime while the
    /// attached exec is still running.
    pub fn use_multi_thread_runtime(&mut self) {
        self.runtime = tokio::runtime::Runtime::new().expect("multi-thread runtime should build");
    }

    pub fn runner(
        &self,
    ) -> AgentRunner<
        '_,
        MockCreator,
        MockLifecycle,
        MockExec,
        MockUploader,
        StubHostRunner,
        MockTokenClient,
    > {
        AgentRunner {
            creator: &self.creator,
            lifecycle: &self.lifecycle,
            exec: &self.exec,
            uploader: &self.uploader,
            host_runner: &self.host_runner,
            token_client: None,
            clock: &self.clock,
            env: &self.env,
            runtime: self.runtime.handle(),
            exec_mode: crate::engine::ExecMode::Detached,
        }
    }
}

/// Environment with a runtime directory, so a clone plan can build a store.
fn runtime_env() -> MockEnv {
    runtime_env_at("/run/user/1000")
}

/// Environment whose runtime directory is `path`.
pub fn runtime_env_at(path: &str) -> MockEnv {
    let owned = String::from(path);
    let mut env = MockEnv::new();
    env.expect_string()
        .returning(move |key| (key == "XDG_RUNTIME_DIR").then(|| owned.clone()));
    env
}

/// Environment with both a runtime directory and a host `HOME` directory.
pub fn runtime_env_with_home(runtime_dir: &str, home: &str) -> MockEnv {
    let runtime = String::from(runtime_dir);
    let home_dir = String::from(home);
    let mut env = MockEnv::new();
    env.expect_string().returning(move |key| match key {
        "XDG_RUNTIME_DIR" => Some(runtime.clone()),
        "HOME" => Some(home_dir.clone()),
        _ => None,
    });
    env
}

#[fixture]
pub fn harness() -> Harness {
    Harness::new()
}

pub fn run_plan() -> RunPlan {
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

pub fn server_error(status_code: u16) -> bollard::errors::Error {
    bollard::errors::Error::DockerResponseServerError {
        status_code,
        message: String::from("engine rejected request"),
    }
}

pub fn created_response() -> ContainerCreateResponse {
    ContainerCreateResponse {
        id: String::from("ctr"),
        warnings: Vec::new(),
    }
}

/// Return whether no session token store remains under `runtime_path`.
pub fn token_store_is_empty(runtime_path: &camino::Utf8Path) -> bool {
    let Ok(root) =
        cap_std::fs_utf8::Dir::open_ambient_dir(runtime_path, cap_std::ambient_authority())
    else {
        return true;
    };
    match root.read_dir("podbot") {
        Ok(entries) => entries.count() == 0,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// Run `operation` on a worker thread and fail if it does not return in time.
pub fn run_bounded<T: Send + 'static>(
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

/// Block until `flag` is set.
pub async fn wait_for_flag(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A completed exec inspection result.
pub fn completed_exec() -> bollard::models::ExecInspectResponse {
    bollard::models::ExecInspectResponse {
        exit_code: Some(0),
        running: Some(false),
        ..bollard::models::ExecInspectResponse::default()
    }
}

/// Expect the daemon stop that releases the work, then teardown's stop and
/// removal, storing `true` in `stopped` when the daemon stop runs.
pub fn expect_daemon_stop_then_teardown(harness: &mut Harness, stopped: Arc<AtomicBool>) {
    harness
        .lifecycle
        .expect_stop_container()
        .times(2)
        .returning(move |_, _| {
            stopped.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });
    harness
        .lifecycle
        .expect_remove_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
}

/// A token client that returns an already-expired first token, then fails
/// every later refresh once `trigger` is set.
///
/// Gating the failures keeps the daemon alive while preparation runs, so the
/// failure lands after the pending request has started rather than before it.
pub fn failing_refresh_client(trigger: Arc<AtomicBool>) -> MockTokenClient {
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
            let started = Arc::clone(&trigger);
            Box::pin(async move {
                wait_for_flag(&started).await;
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("github unavailable"),
                })
            })
        });
    client
}
