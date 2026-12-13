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
mod entry;
mod request;
#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod tests;

use mockable::{Clock, Env};

use crate::api::{CommandOutcome, GitIdentityParams, RunRequest, configure_container_git_identity};
use crate::config::{AppConfig, WorkspaceSource};
use crate::engine::{
    ContainerCreator, ContainerExecClient, ContainerLifecycleClient, ContainerUploader,
    CredentialUploadRequest, EngineConnector, ExecMode, HostCommandRunner, RepositoryCloneRequest,
    block_on_runtime_handle, clone_repository_into_workspace,
};
use crate::error::{ConfigError, ContainerError, PodbotError, Result as PodbotResult};
use crate::github::{
    DEFAULT_EXPIRY_BUFFER, DaemonShutdown, DaemonShutdownSignal, GitHubInstallationTokenClient,
    InstallationAccessToken, RefreshContext, TokenStore,
};

use daemon::{
    DaemonGuard, DaemonRun, daemon_loop, daemon_thread_panicked, installation_id_from_plan,
    react_to_daemon_result, report_daemon_outcome,
};
pub use entry::run_agent;
use request::{RunPlan, agent_environment, agent_exec_request, build_run_plan, host_home_dir};

/// Grace period before the engine kills a container during teardown.
const TEARDOWN_GRACE_SECONDS: i32 = 10;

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
        let initial_token = self.prepare_token(config, plan)?;
        let container_id = self.create_and_start(plan)?;
        if let Err(error) = self.verify_token_mount(plan, &container_id) {
            let teardown = self.teardown(&container_id);
            return combine(Err(error), teardown);
        }
        let work = || self.run_inside(config, plan, &container_id);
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
    fn prepare_token(
        &self,
        config: &AppConfig,
        plan: &RunPlan,
    ) -> PodbotResult<Option<InstallationAccessToken>> {
        let (Some(client), Some(store)) = (self.token_client, plan.token_store.as_ref()) else {
            return Ok(None);
        };
        let installation_id = installation_id(config)?;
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
        container_id: &str,
    ) -> PodbotResult<CommandOutcome> {
        self.upload_credentials(config, container_id)?;
        self.configure_git(container_id)?;
        self.clone_workspace(config, plan, container_id)?;
        self.exec_agent(config, plan, container_id)
    }

    /// Upload selected host credential families into the container.
    ///
    /// Disabling both credential families is a successful no-op, so the host
    /// home directory is not resolved in that case: a host without `HOME`
    /// must not fail a run that copies nothing.
    fn upload_credentials(&self, config: &AppConfig, container_id: &str) -> PodbotResult<()> {
        if !config.creds.copy_claude && !config.creds.copy_codex {
            return Ok(());
        }
        let home = host_home_dir(self.env)?;
        let request = CredentialUploadRequest::from_app_config(container_id, home, config);
        EngineConnector::upload_credentials(self.runtime, self.uploader, &request)?;
        Ok(())
    }

    /// Copy the host Git identity into the container.
    fn configure_git(&self, container_id: &str) -> PodbotResult<()> {
        let params = GitIdentityParams {
            client: self.exec,
            host_runner: self.host_runner,
            container_id,
            runtime_handle: self.runtime,
        };
        configure_container_git_identity(&params)?;
        Ok(())
    }

    /// Clone the repository when the workspace source requires it.
    fn clone_workspace(
        &self,
        config: &AppConfig,
        plan: &RunPlan,
        container_id: &str,
    ) -> PodbotResult<()> {
        if config.workspace.source != WorkspaceSource::GithubClone {
            return Ok(());
        }
        let request = RepositoryCloneRequest {
            container_id,
            repository: &plan.repository,
            branch: &plan.branch,
            workspace_base_dir: &plan.workspace_path,
            askpass_path: &plan.askpass_path,
        };
        clone_repository_into_workspace(self.runtime, self.exec, &request)?;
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
        container_id: &str,
    ) -> PodbotResult<CommandOutcome> {
        let request = agent_exec_request(config, container_id)?;
        let engine_request = crate::engine::ExecRequest::new(
            request.container(),
            request.command().to_vec(),
            self.exec_mode,
        )?
        .with_tty(request.tty())
        .with_env(Some(agent_environment(plan)));
        let result = EngineConnector::exec(self.runtime, self.exec, &engine_request)?;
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
        F: FnOnce() -> PodbotResult<CommandOutcome>,
    {
        let DaemonRun {
            plan,
            container_id,
            initial_token,
        } = run;
        let (Some(initial), Some(store), Some(client)) =
            (initial_token, plan.token_store.as_ref(), self.token_client)
        else {
            return work();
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

        std::thread::scope(|scope| {
            // The guard owns the shutdown handle so a panic in `work` still
            // signals the daemon before the scope joins its thread.
            let guard = DaemonGuard::new(shutdown);
            let daemon = scope.spawn(move || {
                let result = run_daemon_catching_panic(&context, signal, initial);
                react_to_daemon_result(&result, self.runtime, self.lifecycle, container_id);
                result
            });
            let work_result = work();
            guard.signal();
            let daemon_result = daemon
                .join()
                .unwrap_or_else(|_| Err(daemon_thread_panicked()));
            report_daemon_outcome(work_result, daemon_result)
        })
    }

    /// Confirm the container mounts the token directory the daemon writes.
    ///
    /// A store the container never mounted is silently useless, so check the
    /// live mounts before the agent runs without refresh.
    fn verify_token_mount(&self, plan: &RunPlan, container_id: &str) -> PodbotResult<()> {
        if plan.token_store.is_none() {
            return Ok(());
        }
        let inspected =
            EngineConnector::inspect_container(self.runtime, self.lifecycle, container_id)?;
        let mounted = inspected
            .mounts
            .unwrap_or_default()
            .iter()
            .filter_map(|mount| mount.destination.as_deref())
            .any(|destination| destination == crate::github::CONTAINER_TOKEN_DIR);
        if mounted {
            return Ok(());
        }
        Err(ConfigError::MissingRequired {
            field: String::from("container.token_mount"),
        }
        .into())
    }

    /// Stop and remove the container, tolerating an already-absent container.
    fn teardown(&self, container_id: &str) -> PodbotResult<()> {
        let stop_error = EngineConnector::stop_container(
            self.runtime,
            self.lifecycle,
            container_id,
            TEARDOWN_GRACE_SECONDS,
        )
        .err()
        .filter(|error| !is_not_found(error));
        let remove_error =
            EngineConnector::remove_container(self.runtime, self.lifecycle, container_id)
                .err()
                .filter(|error| !is_not_found(error));

        match (stop_error, remove_error) {
            (Some(error), _) | (None, Some(error)) => Err(error),
            (None, None) => Ok(()),
        }
    }
}

/// Resolve the installation identifier required by the daemon.
/// Run the daemon loop, converting a panic into a recoverable failure so the
/// sandbox still stops rather than waiting for the agent to exit.
fn run_daemon_catching_panic(
    context: &RefreshContext<'_>,
    signal: DaemonShutdownSignal,
    initial: InstallationAccessToken,
) -> PodbotResult<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        daemon_loop(context, signal, initial)
    }))
    .unwrap_or_else(|_| Err(daemon_thread_panicked()))
}

fn installation_id(config: &AppConfig) -> PodbotResult<u64> {
    config.github.installation_id.ok_or_else(|| {
        ConfigError::MissingRequired {
            field: String::from("github.installation_id"),
        }
        .into()
    })
}

/// Return whether an error means the container no longer exists.
const fn is_not_found(error: &PodbotError) -> bool {
    matches!(
        error,
        PodbotError::Container(ContainerError::NotFound { .. })
    )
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
