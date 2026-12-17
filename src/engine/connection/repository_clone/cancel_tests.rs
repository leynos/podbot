//! Cancellation coverage for repository preparation.
//!
//! The token daemon is already running while the clone executes, so a daemon
//! failure must release a pending clone rather than leaving the caller to wait
//! for Git to finish. These cases pin that contract at the runner boundary.

use super::*;
use crate::api::{AskpassPath, BranchName, RepositoryRef, WorkspacePath};
use crate::engine::{
    CancelToken, CreateExecFuture, InspectExecFuture, ResizeExecFuture, StartExecFuture,
};
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions};
use mockall::mock;
use rstest::rstest;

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

/// A runtime plus the typed clone request fields the helpers need.
fn fixtures() -> eyre::Result<(
    tokio::runtime::Runtime,
    RepositoryRef,
    BranchName,
    WorkspacePath,
    AskpassPath,
)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let repository = RepositoryRef::parse("leynos/podbot")?;
    let branch = BranchName::parse("main")?;
    let workspace = WorkspacePath::parse("/work")?;
    let askpass = AskpassPath::parse("/usr/local/bin/git-askpass")?;
    Ok((runtime, repository, branch, workspace, askpass))
}

/// An already-cancelled clone runs no daemon command and fails closed.
///
/// The create future is constructed (recording the call) before the race
/// fires, so `create_exec` is expected exactly once while start and inspect
/// are never reached.
#[rstest]
fn a_cancelled_clone_before_start_runs_no_inspection() {
    let (runtime, repository, branch, workspace, askpass) =
        fixtures().expect("fixtures should build");
    let mut client = MockExecClient::new();
    client.expect_create_exec().times(1).returning(|_, _| {
        Box::pin(async {
            Ok(bollard::exec::CreateExecResults {
                id: String::from("e"),
            })
        })
    });
    client.expect_start_exec().never();
    client.expect_inspect_exec().never();

    let cancel = CancelToken::new();
    cancel.cancel();
    let clone_request = RepositoryCloneRequest {
        container_id: "sandbox-clone",
        repository: &repository,
        branch: &branch,
        workspace_base_dir: &workspace,
        askpass_path: &askpass,
    };

    let result = clone_repository_into_workspace_with_cancel(
        runtime.handle(),
        &client,
        &clone_request,
        Some(&cancel),
    );

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::ExecFailed { .. }))
        ),
        "a cancelled clone must fail closed, got {result:?}"
    );
}

/// Without a token the clone proceeds exactly as before.
///
/// This guards the `None` path: adding cancellation must not change the
/// uncancelled behaviour, so a successful clone still completes both the
/// clone and the branch verification.
#[rstest]
fn an_uncancelled_clone_still_completes() {
    let (runtime, repository, branch, workspace, askpass) =
        fixtures().expect("fixtures should build");
    let mut client = MockExecClient::new();
    client.expect_create_exec().times(2).returning(|_, _| {
        Box::pin(async {
            Ok(bollard::exec::CreateExecResults {
                id: String::from("e"),
            })
        })
    });
    client
        .expect_start_exec()
        .times(2)
        .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
    client.expect_inspect_exec().times(2).returning(|_| {
        Box::pin(async {
            Ok(bollard::models::ExecInspectResponse {
                exit_code: Some(0),
                running: Some(false),
                ..bollard::models::ExecInspectResponse::default()
            })
        })
    });

    let clone_request = RepositoryCloneRequest {
        container_id: "sandbox-clone",
        repository: &repository,
        branch: &branch,
        workspace_base_dir: &workspace,
        askpass_path: &askpass,
    };

    let result = clone_repository_into_workspace_with_cancel(
        runtime.handle(),
        &client,
        &clone_request,
        None,
    );

    let completed = result.expect("an uncancelled clone should succeed");
    assert_eq!(completed.workspace_path, "/work");
    assert_eq!(completed.checked_out_branch, "main");
}
