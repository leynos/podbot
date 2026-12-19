//! Agent orchestration lifecycle.
//!
//! Implements the seven-step execution flow from the design document: create
//! the sandbox container, inject credentials and allowlisted environment
//! values, configure Git identity, acquire and refresh a GitHub App token,
//! prepare the workspace, and launch the agent with an attached terminal.
//!
//! Every dependency is injected so the lifecycle is testable without an
//! engine, GitHub, or a real clock. Teardown is explicit: the container is
//! stopped and removed on every path.

mod daemon;
#[cfg(test)]
mod daemon_success_tests;
#[cfg(test)]
mod daemon_tests;
mod entry;
mod lifecycle;
mod request;
#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod token_mount_tests;

use mockable::{Clock, Env};

use crate::api::{
    CommandOutcome, GitIdentityParams, RunRequest, configure_container_git_identity_with_cancel,
};
use crate::config::{AppConfig, WorkspaceSource};
use crate::engine::{
    ContainerCreator, ContainerExecClient, ContainerLifecycleClient, ContainerUploader,
    CredentialUploadRequest, EngineConnector, ExecMode, HostCommandRunner, RepositoryCloneRequest,
    block_on_runtime_handle, clone_repository_into_workspace_with_cancel,
};
use crate::error::{PodbotError, Result as PodbotResult};
use crate::github::{
    DEFAULT_EXPIRY_BUFFER, DaemonShutdown, GitHubInstallationTokenClient, InstallationAccessToken,
    RefreshContext, TokenStore,
};

use daemon::{
    DaemonGuard, DaemonRun, DaemonThread, daemon_thread_panicked, installation_id_from_plan,
    report_daemon_outcome, run_daemon_thread,
};
pub use entry::run_agent;
use request::{RunPlan, agent_environment, agent_exec_request, build_run_plan, host_home_dir};

/// Injected dependencies for one agent run.
pub(crate) struct AgentRunner<'a, C, L, E, U, H, T>
where
    C: ContainerCreator,
    L: ContainerLifecycleClient + Sync,
    E: ContainerExecClient + Sync,
    U: ContainerUploader,
    H: HostCommandRunner,
    T: GitHubInstallationTokenClient,
{
    /// Container creation port.
    pub(crate) creator: &'a C,
    /// Container lifecycle port.
    pub(crate) lifecycle: &'a L,
    /// Container exec port.
    pub(crate) exec: &'a E,
    /// Credential upload port.
    pub(crate) uploader: &'a U,
    /// Host command runner used to read Git identity.
    pub(crate) host_runner: &'a H,
    /// GitHub token client, present only for clone-based workspaces.
    pub(crate) token_client: Option<&'a T>,
    /// Clock used for session identifiers and daemon scheduling.
    pub(crate) clock: &'a dyn Clock,
    /// Environment used for allowlisted values and the host home directory.
    pub(crate) env: &'a dyn Env,
    /// Runtime handle used for blocking engine calls.
    pub(crate) runtime: &'a tokio::runtime::Handle,
    /// Exec mode for the agent session; attached in production.
    pub(crate) exec_mode: ExecMode,
}

/// The container an in-container step targets, plus any cancellation to honour.
///
/// Grouping them keeps the preparation and launch helpers within the
/// argument-count limit and makes the cancellation contract explicit.
#[derive(Clone, Copy)]
struct Target<'a> {
    /// Engine container identifier the step acts on.
    container_id: &'a str,
    /// Cancellation honoured by preparation steps and the agent exec.
    cancel: Option<&'a crate::engine::CancelToken>,
}

impl<C, L, E, U, H, T> AgentRunner<'_, C, L, E, U, H, T>
where
    C: ContainerCreator + Sync,
    L: ContainerLifecycleClient + Sync,
    E: ContainerExecClient + Sync,
    U: ContainerUploader + Sync,
    H: HostCommandRunner + Sync,
    T: GitHubInstallationTokenClient,
{
    /// Execute the full lifecycle for a run request.
    ///
    /// # Errors
    ///
    /// Returns validation errors before any engine work, and container,
    /// filesystem, GitHub, or exec errors from the lifecycle. Teardown and
    /// token-store cleanup failures are reported after the primary result.
    pub(crate) fn run(
        &self,
        config: &AppConfig,
        request: &RunRequest,
    ) -> PodbotResult<CommandOutcome> {
        let plan = build_run_plan(config, request, self.clock, self.env)?;
        let result = self.execute(config, &plan);
        let cleanup = plan
            .token_store
            .as_ref()
            .map_or(Ok(()), TokenStore::cleanup);
        combine(result, cleanup)
    }

    /// Run the container lifecycle and always attempt teardown afterwards.
    fn execute(&self, config: &AppConfig, plan: &RunPlan) -> PodbotResult<CommandOutcome> {
        tracing::info!(
            session_id = %plan.session_id,
            container_name = %plan.container_name,
            "starting agent sandbox"
        );
        let initial_token = self.prepare_token(plan)?;
        let container_id = self.create_and_start(plan)?;
        if let Err(error) = self.verify_token_mount(plan, &container_id) {
            let teardown = self.teardown(&container_id);
            return combine(Err(error), teardown);
        }
        let work = |cancel: Option<&crate::engine::CancelToken>| {
            self.run_inside(
                config,
                plan,
                Target {
                    container_id: &container_id,
                    cancel,
                },
            )
        };
        let run = DaemonRun {
            plan,
            container_id: &container_id,
            initial_token,
        };
        let daemon = self.run_with_daemon(run, work);
        let teardown = self.teardown(&container_id);
        combine(daemon, teardown)
    }

    /// Acquire and persist the first installation token before container start.
    fn prepare_token(&self, plan: &RunPlan) -> PodbotResult<Option<InstallationAccessToken>> {
        let (Some(client), Some(store)) = (self.token_client, plan.token_store.as_ref()) else {
            return Ok(None);
        };
        let installation_id = installation_id_from_plan(plan)?;
        let token = block_on_runtime_handle(self.runtime, async {
            client
                .acquire_installation_token(installation_id, DEFAULT_EXPIRY_BUFFER)
                .await
                .map_err(PodbotError::from)
        })?;
        store.write_token(token.token())?;
        Ok(Some(token))
    }

    /// Create and start the sandbox container.
    fn create_and_start(&self, plan: &RunPlan) -> PodbotResult<String> {
        let container_id =
            EngineConnector::create_container(self.runtime, self.creator, &plan.create_request)?;
        if let Err(error) =
            EngineConnector::start_container(self.runtime, self.lifecycle, &container_id)
        {
            // The container exists but never started; removal is best effort
            // because the start error is the failure the caller must see.
            if let Err(cleanup_error) =
                EngineConnector::remove_container(self.runtime, self.lifecycle, &container_id)
            {
                tracing::debug!(
                    %cleanup_error,
                    "failed to remove container after a start failure"
                );
            }
            return Err(error);
        }
        Ok(container_id)
    }

    /// Perform all in-container preparation and launch the agent.
    fn run_inside(
        &self,
        config: &AppConfig,
        plan: &RunPlan,
        target: Target<'_>,
    ) -> PodbotResult<CommandOutcome> {
        self.upload_credentials(config, target)?;
        self.configure_git(target)?;
        self.clone_workspace(config, plan, target)?;
        self.exec_agent(config, plan, target)
    }

    /// Upload selected host credential families into the container.
    ///
    /// Disabling both credential families is a successful no-op, so the host
    /// home directory is not resolved in that case: a host without `HOME`
    /// must not fail a run that copies nothing.
    fn upload_credentials(&self, config: &AppConfig, target: Target<'_>) -> PodbotResult<()> {
        if !config.creds.copy_claude && !config.creds.copy_codex {
            return Ok(());
        }
        let home = host_home_dir(self.env)?;
        let request = CredentialUploadRequest::from_app_config(target.container_id, home, config);
        if let Some(token) = target.cancel {
            block_on_runtime_handle(
                self.runtime,
                EngineConnector::upload_credentials_async_with_cancel(
                    self.uploader,
                    &request,
                    token,
                ),
            )?;
        } else {
            EngineConnector::upload_credentials(self.runtime, self.uploader, &request)?;
        }
        Ok(())
    }

    /// Copy the host Git identity into the container.
    fn configure_git(&self, target: Target<'_>) -> PodbotResult<()> {
        let params = GitIdentityParams {
            client: self.exec,
            host_runner: self.host_runner,
            container_id: target.container_id,
            runtime_handle: self.runtime,
        };
        configure_container_git_identity_with_cancel(&params, target.cancel)?;
        Ok(())
    }

    /// Clone the repository when the workspace source requires it.
    fn clone_workspace(
        &self,
        config: &AppConfig,
        plan: &RunPlan,
        target: Target<'_>,
    ) -> PodbotResult<()> {
        if config.workspace.source != WorkspaceSource::GithubClone {
            return Ok(());
        }
        let request = RepositoryCloneRequest {
            container_id: target.container_id,
            repository: &plan.repository,
            branch: &plan.branch,
            workspace_base_dir: &plan.workspace_path,
            askpass_path: &plan.askpass_path,
        };
        clone_repository_into_workspace_with_cancel(
            self.runtime,
            self.exec,
            &request,
            target.cancel,
        )?;
        Ok(())
    }

    /// Launch the agent and map its exit code to a command outcome.
    ///
    /// The exec targets the engine identifier, not the container name:
    /// preparation steps run by ID, and a rename between preparation and launch
    /// must not send the agent to a different container.
    fn exec_agent(
        &self,
        config: &AppConfig,
        plan: &RunPlan,
        target: Target<'_>,
    ) -> PodbotResult<CommandOutcome> {
        let request = agent_exec_request(config, target.container_id)?;
        let engine_request = crate::engine::ExecRequest::new(
            request.container(),
            request.command().to_vec(),
            self.exec_mode,
        )?
        .with_tty(request.tty())
        .with_env(Some(agent_environment(plan)));
        let result = match target.cancel {
            Some(token) => EngineConnector::exec_with_cancel(
                self.runtime,
                self.exec,
                &engine_request,
                token.clone(),
            )?,
            None => EngineConnector::exec(self.runtime, self.exec, &engine_request)?,
        };
        let code = result.exit_code();
        if code == 0 {
            Ok(CommandOutcome::Success)
        } else {
            Ok(CommandOutcome::CommandExit { code })
        }
    }

    /// Run `work` while the token daemon refreshes the mounted token.
    ///
    /// The daemon runs on its own scoped thread with an independent runtime so
    /// it cannot block the attached agent session. When no token client or
    /// store is configured, `work` runs directly.
    ///
    /// A daemon failure stops the sandbox. Without a usable token the session
    /// must not continue, and stopping the container releases the attached
    /// exec so the caller is not blocked until the agent chooses to exit. The
    /// daemon's error becomes the reported failure, because it explains why
    /// the sandbox was torn down.
    fn run_with_daemon<F>(&self, run: DaemonRun<'_>, work: F) -> PodbotResult<CommandOutcome>
    where
        F: FnOnce(Option<&crate::engine::CancelToken>) -> PodbotResult<CommandOutcome>,
    {
        let DaemonRun {
            plan,
            container_id,
            initial_token,
        } = run;
        let (Some(initial), Some(store), Some(client)) =
            (initial_token, plan.token_store.as_ref(), self.token_client)
        else {
            return work(None);
        };
        let installation_id = installation_id_from_plan(plan)?;
        let context = RefreshContext {
            client,
            installation_id,
            store,
            clock: self.clock,
        };
        let shutdown = DaemonShutdown::new();
        let signal = shutdown.subscribe();

        // The attached exec stops when this token fires, so a daemon failure can
        // end the session even if the sandbox cannot be stopped or removed.
        let cancel = crate::engine::CancelToken::new();
        let cancel_for_daemon = cancel.clone();
        std::thread::scope(|scope| {
            // The guard owns the shutdown handle so a panic in `work` still
            // signals the daemon before the scope joins its thread.
            let guard = DaemonGuard::new(shutdown);
            let daemon = scope.spawn(move || {
                run_daemon_thread(DaemonThread {
                    context: &context,
                    signal,
                    initial,
                    lifecycle: self.lifecycle,
                    container_id,
                    cancel: &cancel_for_daemon,
                })
            });
            let work_result = work(Some(&cancel));
            guard.signal();
            let daemon_result = daemon
                .join()
                .unwrap_or_else(|_| Err(daemon_thread_panicked()));
            report_daemon_outcome(work_result, daemon_result)
        })
    }

    /// Confirm the container mounts the token directory the daemon writes.
    fn verify_token_mount(&self, plan: &RunPlan, container_id: &str) -> PodbotResult<()> {
        lifecycle::verify_token_mount(self.runtime, self.lifecycle, plan, container_id)
    }

    /// Stop and remove the container, tolerating an already-absent container.
    ///
    /// Teardown builds its own private runtime, so the runner's runtime handle
    /// is not a dependency here.
    fn teardown(&self, container_id: &str) -> PodbotResult<()> {
        lifecycle::teardown(self.lifecycle, container_id)
    }
}

/// Preserve the primary result while reporting a secondary failure.
fn combine(
    primary: PodbotResult<CommandOutcome>,
    secondary: PodbotResult<()>,
) -> PodbotResult<CommandOutcome> {
    match (primary, secondary) {
        (Ok(outcome), Ok(())) => Ok(outcome),
        (Ok(_), Err(error)) | (Err(error), Ok(())) => Err(error),
        (Err(error), Err(secondary_error)) => {
            tracing::warn!(
                %secondary_error,
                "secondary cleanup failed after the primary run error"
            );
            Err(error)
        }
    }
}
