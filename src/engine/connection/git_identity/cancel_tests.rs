//! Cancellation coverage for container Git identity configuration.
//!
//! A daemon failure cancels a pending `git config` exec while the token
//! daemon's work closure is still running. These cases pin that cancellation
//! releases the host wait and that a live token preserves the normal path.

use std::sync::Arc;

use bollard::exec::{
    CreateExecOptions, CreateExecResults, ResizeExecOptions, StartExecOptions, StartExecResults,
};
use bollard::models::ExecInspectResponse;
use mockall::mock;
use rstest::{fixture, rstest};

use super::{GitIdentityExecutor, HostGitIdentity};
use crate::engine::{
    CancelToken, ContainerExecClient, CreateExecFuture, InspectExecFuture, ResizeExecFuture,
    StartExecFuture,
};
use crate::error::{ContainerError, PodbotError};

mock! {
    ExecClient {}
    impl ContainerExecClient for ExecClient {
        fn create_exec(
            &self,
            container_id: &str,
            options: CreateExecOptions<String>,
        ) -> CreateExecFuture<'_>;
        fn start_exec(
            &self,
            exec_id: &str,
            options: Option<StartExecOptions>,
        ) -> StartExecFuture<'_>;
        fn inspect_exec(&self, exec_id: &str) -> InspectExecFuture<'_>;
        fn resize_exec(
            &self,
            exec_id: &str,
            options: ResizeExecOptions,
        ) -> ResizeExecFuture<'_>;
    }
}

fn identity() -> HostGitIdentity {
    HostGitIdentity {
        name: Some(String::from("Alice")),
        email: Some(String::from("alice@example.com")),
    }
}

#[fixture]
fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Runtime::new()
}

fn expect_create_and_start(client: &mut MockExecClient) {
    client.expect_create_exec().times(1).returning(|_, _| {
        Box::pin(async {
            Ok(CreateExecResults {
                id: String::from("exec-1"),
            })
        })
    });
    client
        .expect_start_exec()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(StartExecResults::Detached) }));
}

fn completed_exec_client(exit_code: i64) -> MockExecClient {
    let mut client = MockExecClient::new();
    client.expect_create_exec().times(2).returning(|_, _| {
        Box::pin(async {
            Ok(CreateExecResults {
                id: String::from("exec-1"),
            })
        })
    });
    client
        .expect_start_exec()
        .times(2)
        .returning(|_, _| Box::pin(async { Ok(StartExecResults::Detached) }));
    client.expect_inspect_exec().times(2).returning(move |_| {
        Box::pin(async move {
            Ok(ExecInspectResponse {
                exit_code: Some(exit_code),
                running: Some(false),
                ..ExecInspectResponse::default()
            })
        })
    });
    client
}

fn pending_exec_client(entered: Arc<tokio::sync::Notify>) -> MockExecClient {
    let mut client = MockExecClient::new();
    expect_create_and_start(&mut client);
    client.expect_inspect_exec().times(1).returning(move |_| {
        entered.notify_one();
        Box::pin(std::future::pending::<
            Result<ExecInspectResponse, bollard::errors::Error>,
        >())
    });
    client
}

#[rstest]
fn cancelling_a_pending_git_config_exec_releases_configuration(
    runtime: std::io::Result<tokio::runtime::Runtime>,
) {
    let runtime_instance = runtime.expect("runtime fixture should initialize");
    let handle = runtime_instance.handle().clone();
    let entered = Arc::new(tokio::sync::Notify::new());
    let waiter = Arc::clone(&entered);
    let client = pending_exec_client(entered);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    runtime_instance.spawn(async move {
        waiter.notified().await;
        trigger.cancel();
    });

    let result = GitIdentityExecutor::new(&handle, &client, "ctr-cancel")
        .with_cancel(Some(&cancel))
        .configure(&identity());

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::ExecFailed {
                ref container_id,
                ref message,
            })) if container_id == "ctr-cancel" && message.contains("cancelled")
        ),
        "a cancelled git config exec must fail closed, got {result:?}"
    );
}

#[rstest]
fn a_live_cancel_token_leaves_git_config_unchanged(
    runtime: std::io::Result<tokio::runtime::Runtime>,
) {
    let runtime_instance = runtime.expect("runtime fixture should initialize");
    let handle = runtime_instance.handle().clone();
    let client = completed_exec_client(0);
    let cancel = CancelToken::new();

    let result = GitIdentityExecutor::new(&handle, &client, "ctr-ok")
        .with_cancel(Some(&cancel))
        .configure(&identity())
        .expect("an uncancelled git config should succeed");

    assert!(
        matches!(result, super::GitIdentityResult::Configured { .. }),
        "expected Configured, got {result:?}"
    );
}
