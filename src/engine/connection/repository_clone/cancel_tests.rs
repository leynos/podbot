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
use crate::error::{ContainerError, PodbotError};
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions};
use bollard::models::ExecInspectResponse;
use mockall::mock;
use rstest::rstest;
use std::sync::mpsc;
use std::time::Duration;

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

/// Which Git command's exit inspection is held pending when cancellation
/// arrives.
#[derive(Clone, Copy, Debug)]
enum PendingInspection {
    /// The clone is still waiting for its exit code.
    Clone,
    /// Branch verification is waiting for its exit code.
    VerifyBranch,
}

/// A completed exec inspection result.
fn completed_inspection() -> ExecInspectResponse {
    ExecInspectResponse {
        exit_code: Some(0),
        running: Some(false),
        ..ExecInspectResponse::default()
    }
}

/// Spawn a thread that cancels `cancel` as soon as the pending inspection
/// announces that it has been entered.
fn cancel_on_entry(
    cancel: &CancelToken,
    entered: mpsc::Receiver<()>,
) -> std::thread::JoinHandle<bool> {
    let token = cancel.clone();
    std::thread::spawn(move || {
        if entered.recv_timeout(Duration::from_secs(5)).is_err() {
            return false;
        }
        token.cancel();
        true
    })
}

/// Configure `client` so the clone inspection never completes, notifying
/// `entered_tx` once inspection starts.
fn expect_pending_clone_inspection(client: &mut MockExecClient, entered_tx: mpsc::Sender<()>) {
    client.expect_create_exec().times(1).returning(|_, _| {
        Box::pin(async {
            Ok(bollard::exec::CreateExecResults {
                id: String::from("clone-exec"),
            })
        })
    });
    client
        .expect_start_exec()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
    client.expect_inspect_exec().times(1).returning(move |_| {
        entered_tx
            .send(())
            .expect("the cancelling receiver should still be waiting");
        Box::pin(std::future::pending::<
            Result<ExecInspectResponse, bollard::errors::Error>,
        >())
    });
}

/// Configure `client` so the clone completes but branch verification's
/// inspection never does, notifying `entered_tx` once verification starts.
fn expect_pending_verification_inspection(
    client: &mut MockExecClient,
    entered_tx: mpsc::Sender<()>,
) {
    client
        .expect_create_exec()
        .times(2)
        .returning(|_, options| {
            let executable = options
                .cmd
                .as_ref()
                .and_then(|command| command.first())
                .map_or("clone-exec", String::as_str);
            let exec_id = if executable == "sh" {
                String::from("verify-exec")
            } else {
                String::from("clone-exec")
            };
            Box::pin(async move { Ok(bollard::exec::CreateExecResults { id: exec_id }) })
        });
    client
        .expect_start_exec()
        .times(2)
        .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
    client
        .expect_inspect_exec()
        .times(2)
        .returning(move |exec_id| {
            if exec_id == "verify-exec" {
                entered_tx
                    .send(())
                    .expect("the cancelling receiver should still be waiting");
                return Box::pin(std::future::pending::<
                    Result<ExecInspectResponse, bollard::errors::Error>,
                >());
            }
            Box::pin(async { Ok(completed_inspection()) })
        });
}

/// Cancelling a live token while a Git command's inspection is pending releases
/// the host wait without waiting for Git to exit.
///
/// The clone case also proves branch verification never starts once the clone
/// is interrupted, because the client only expects the clone session.
#[rstest]
#[case::clone(PendingInspection::Clone)]
#[case::branch_verification(PendingInspection::VerifyBranch)]
fn cancelling_a_pending_git_inspection_releases_preparation(#[case] pending: PendingInspection) {
    let (runtime, repository, branch, workspace, askpass) =
        fixtures().expect("fixtures should build");
    let (entered_tx, entered_rx) = mpsc::channel();
    let mut client = MockExecClient::new();

    match pending {
        PendingInspection::Clone => expect_pending_clone_inspection(&mut client, entered_tx),
        PendingInspection::VerifyBranch => {
            expect_pending_verification_inspection(&mut client, entered_tx);
        }
    }

    let cancel = CancelToken::new();
    let canceller = cancel_on_entry(&cancel, entered_rx);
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
        canceller
            .join()
            .expect("the canceller thread should not panic"),
        "the pending inspection must be entered before cancellation"
    );
    assert!(
        matches!(
            &result,
            Err(PodbotError::Container(ContainerError::ExecFailed { message, .. }))
                if message.contains("cancelled")
        ),
        "a pending Git command cancelled during inspection must fail closed, got {result:?}"
    );
}
