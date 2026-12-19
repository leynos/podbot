//! Repository cloning inside a running sandbox container.
//!
//! Builds Git commands with credential-free argv and uses `GIT_ASKPASS` to let
//! Git obtain credentials from the mounted helper inside the container.

#[cfg(test)]
mod cancel_tests;
mod git_runner;

use self::git_runner::GitCommandRunner;
use crate::api::{AskpassPath, BranchName, RepositoryRef, WorkspacePath};
use crate::engine::ContainerExecClient;
#[cfg(test)]
use crate::error::ContainerError;
use crate::error::PodbotError;

/// Request for cloning a repository into a container workspace.
pub struct RepositoryCloneRequest<'a> {
    /// Target container identifier.
    pub container_id: &'a str,
    /// Validated repository coordinates.
    pub repository: &'a RepositoryRef,
    /// Validated target branch.
    pub branch: &'a BranchName,
    /// Validated absolute in-container workspace path.
    pub workspace_base_dir: &'a WorkspacePath,
    /// Validated in-container path to the `GIT_ASKPASS` helper.
    pub askpass_path: &'a AskpassPath,
}

/// Successful repository clone result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryCloneResult {
    /// Exact workspace path used as the clone destination.
    pub workspace_path: String,
    /// Branch verified as checked out after cloning.
    pub checked_out_branch: String,
}

/// Clone a GitHub repository into the requested workspace path.
///
/// # Errors
///
/// Returns validation errors for missing paths and `ContainerError::ExecFailed`
/// when either clone or branch verification fails in the container.
pub fn clone_repository_into_workspace<C: ContainerExecClient + Sync>(
    runtime: &tokio::runtime::Handle,
    client: &C,
    request: &RepositoryCloneRequest<'_>,
) -> Result<RepositoryCloneResult, PodbotError> {
    clone_repository_into_workspace_with_cancel(runtime, client, request, None)
}

/// Clone a repository, interrupting preparation when `cancel` fires.
///
/// The token daemon is already running while preparation executes, so a daemon
/// failure must release a pending clone or branch verification rather than
/// leaving the caller to wait for Git to finish on its own.
///
/// Cancellation releases only the host-side wait: dropping the engine call
/// does not establish that the in-container Git process has stopped.
///
/// # Parameters
/// - `runtime`: Handle of the runtime that drives the blocking exec calls.
/// - `client`: Exec port used to run the clone and branch verification.
/// - `request`: Validated clone coordinates and container identifier.
/// - `cancel`: Optional cancellation token. `None` preserves the uncancellable
///   execution behaviour of [`clone_repository_into_workspace`].
///
/// # Returns
/// The workspace path and the branch verified as checked out once both Git
/// commands exit successfully.
///
/// # Errors
///
/// Returns the same errors as [`clone_repository_into_workspace`], plus
/// `ContainerError::ExecFailed` when cancellation interrupts a command.
pub fn clone_repository_into_workspace_with_cancel<C: ContainerExecClient + Sync>(
    runtime: &tokio::runtime::Handle,
    client: &C,
    request: &RepositoryCloneRequest<'_>,
    cancel: Option<&crate::engine::CancelToken>,
) -> Result<RepositoryCloneResult, PodbotError> {
    run_clone(runtime, client, request, cancel)?;
    verify_checked_out_branch(runtime, client, request, cancel)?;

    Ok(RepositoryCloneResult {
        workspace_path: String::from(request.workspace_base_dir.as_str()),
        checked_out_branch: String::from(request.branch.as_str()),
    })
}

fn run_clone<C: ContainerExecClient + Sync>(
    runtime: &tokio::runtime::Handle,
    client: &C,
    request: &RepositoryCloneRequest<'_>,
    cancel: Option<&crate::engine::CancelToken>,
) -> Result<(), PodbotError> {
    let runner = GitCommandRunner {
        runtime,
        client,
        request,
        cancel,
    };
    let command = vec![
        String::from("git"),
        String::from("clone"),
        String::from("--branch"),
        String::from(request.branch.as_str()),
        String::from("--single-branch"),
        github_remote(request),
        String::from(request.workspace_base_dir.as_str()),
    ];
    run_git_command(&runner, command, "git clone")
}

fn verify_checked_out_branch<C: ContainerExecClient + Sync>(
    runtime: &tokio::runtime::Handle,
    client: &C,
    request: &RepositoryCloneRequest<'_>,
    cancel: Option<&crate::engine::CancelToken>,
) -> Result<(), PodbotError> {
    let runner = GitCommandRunner {
        runtime,
        client,
        request,
        cancel,
    };
    let command = vec![
        String::from("sh"),
        String::from("-c"),
        String::from(r#"test "$(git -C "$1" rev-parse --abbrev-ref HEAD)" = "$2""#),
        String::from("podbot-verify-branch"),
        String::from(request.workspace_base_dir.as_str()),
        String::from(request.branch.as_str()),
    ];
    run_git_command(&runner, command, "branch verification")
}

fn run_git_command<C: ContainerExecClient + Sync>(
    runner: &GitCommandRunner<'_, C>,
    command: Vec<String>,
    label: &str,
) -> Result<(), PodbotError> {
    runner.run(command, label)
}

fn github_remote(request: &RepositoryCloneRequest<'_>) -> String {
    format!(
        "https://github.com/{}/{}.git",
        request.repository.owner(),
        request.repository.name()
    )
}

#[cfg(test)]
mod tests {
    //! Unit tests for container repository-clone command construction.

    use std::io;

    use super::*;
    use crate::engine::{CreateExecFuture, InspectExecFuture, ResizeExecFuture, StartExecFuture};
    use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions};
    use eyre::ensure;
    use mockall::{mock, predicate::eq};
    use rstest::{fixture, rstest};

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

    #[fixture]
    fn runtime() -> io::Result<(tokio::runtime::Runtime, tokio::runtime::Handle)> {
        let rt = tokio::runtime::Runtime::new()?;
        let handle = rt.handle().clone();
        Ok((rt, handle))
    }

    /// Typed request values (repository, branch, workspace, askpass) shared
    /// by the clone tests, all parsed from the same fixed inputs.
    #[fixture]
    fn typed_values() -> Result<(RepositoryRef, BranchName, WorkspacePath, AskpassPath), PodbotError>
    {
        let repository = RepositoryRef::parse("leynos/podbot")?;
        let branch = BranchName::parse("main")?;
        let workspace = WorkspacePath::parse("/work")?;
        let askpass = AskpassPath::parse("/usr/local/bin/git-askpass")?;
        Ok((repository, branch, workspace, askpass))
    }

    fn request<'a>(
        repository: &'a RepositoryRef,
        branch_name: &'a BranchName,
        workspace: &'a WorkspacePath,
        askpass: &'a AskpassPath,
    ) -> RepositoryCloneRequest<'a> {
        RepositoryCloneRequest {
            container_id: "sandbox-clone",
            repository,
            branch: branch_name,
            workspace_base_dir: workspace,
            askpass_path: askpass,
        }
    }

    fn expect_exec(client: &mut MockExecClient, command: Vec<&'static str>, exit_code: i64) {
        let expected: Vec<String> = command.into_iter().map(String::from).collect();
        client
            .expect_create_exec()
            .withf(move |container_id, options| {
                container_id == "sandbox-clone"
                    && options.cmd.as_ref() == Some(&expected)
                    && options.env.as_ref().is_some_and(|env| {
                        env == &vec![
                            String::from("GIT_ASKPASS=/usr/local/bin/git-askpass"),
                            String::from("GIT_TERMINAL_PROMPT=0"),
                        ]
                    })
            })
            .times(1)
            .returning(|_, _| {
                Box::pin(async {
                    Ok(bollard::exec::CreateExecResults {
                        id: String::from("exec-id"),
                    })
                })
            });
        client
            .expect_start_exec()
            .with(
                eq("exec-id"),
                eq(Some(StartExecOptions {
                    detach: true,
                    tty: false,
                    output_capacity: None,
                })),
            )
            .times(1)
            .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
        client.expect_inspect_exec().times(1).returning(move |_| {
            Box::pin(async move {
                Ok(bollard::models::ExecInspectResponse {
                    exit_code: Some(exit_code),
                    running: Some(false),
                    ..Default::default()
                })
            })
        });
    }

    fn arrange_successful_clone(client: &mut MockExecClient) {
        expect_exec(
            client,
            vec![
                "git",
                "clone",
                "--branch",
                "main",
                "--single-branch",
                "https://github.com/leynos/podbot.git",
                "/work",
            ],
            0,
        );
    }

    #[rstest]
    fn clones_repository_and_verifies_branch(
        runtime: io::Result<(tokio::runtime::Runtime, tokio::runtime::Handle)>,
        typed_values: Result<(RepositoryRef, BranchName, WorkspacePath, AskpassPath), PodbotError>,
    ) -> eyre::Result<()> {
        let (_rt, handle) = runtime?;
        let (repository, branch, workspace, askpass) = typed_values?;
        let mut client = MockExecClient::new();
        let clone_request = request(&repository, &branch, &workspace, &askpass);
        arrange_successful_clone(&mut client);
        expect_exec(
            &mut client,
            vec![
                "sh",
                "-c",
                r#"test "$(git -C "$1" rev-parse --abbrev-ref HEAD)" = "$2""#,
                "podbot-verify-branch",
                "/work",
                "main",
            ],
            0,
        );

        let result = clone_repository_into_workspace(&handle, &client, &clone_request)?;

        ensure!(
            result.workspace_path == "/work",
            "expected workspace path /work, got {}",
            result.workspace_path
        );
        ensure!(
            result.checked_out_branch == "main",
            "expected checked-out branch main, got {}",
            result.checked_out_branch
        );
        Ok(())
    }

    #[rstest]
    fn clone_failure_returns_exec_error(
        runtime: io::Result<(tokio::runtime::Runtime, tokio::runtime::Handle)>,
        typed_values: Result<(RepositoryRef, BranchName, WorkspacePath, AskpassPath), PodbotError>,
    ) -> eyre::Result<()> {
        let (_rt, handle) = runtime?;
        let (repository, branch, workspace, askpass) = typed_values?;
        let mut client = MockExecClient::new();
        let clone_request = request(&repository, &branch, &workspace, &askpass);
        expect_exec(
            &mut client,
            vec![
                "git",
                "clone",
                "--branch",
                "main",
                "--single-branch",
                "https://github.com/leynos/podbot.git",
                "/work",
            ],
            128,
        );

        let result = clone_repository_into_workspace(&handle, &client, &clone_request);

        ensure!(
            matches!(
                &result,
                Err(PodbotError::Container(ContainerError::ExecFailed { .. }))
            ),
            "expected ExecFailed on clone failure, got {result:?}"
        );
        Ok(())
    }

    #[rstest]
    fn branch_verification_failure_returns_exec_error(
        runtime: io::Result<(tokio::runtime::Runtime, tokio::runtime::Handle)>,
        typed_values: Result<(RepositoryRef, BranchName, WorkspacePath, AskpassPath), PodbotError>,
    ) -> eyre::Result<()> {
        let (_rt, handle) = runtime?;
        let (repository, branch, workspace, askpass) = typed_values?;
        let mut client = MockExecClient::new();
        let clone_request = request(&repository, &branch, &workspace, &askpass);
        arrange_successful_clone(&mut client);
        // Branch verification fails (exit code 1).
        expect_exec(
            &mut client,
            vec![
                "sh",
                "-c",
                r#"test "$(git -C "$1" rev-parse --abbrev-ref HEAD)" = "$2""#,
                "podbot-verify-branch",
                "/work",
                "main",
            ],
            1,
        );

        let result = clone_repository_into_workspace(&handle, &client, &clone_request);

        ensure!(
            matches!(
                &result,
                Err(PodbotError::Container(ContainerError::ExecFailed { .. }))
            ),
            "expected ExecFailed on branch verification failure, got {result:?}"
        );
        Ok(())
    }
}
