//! Running one Git command inside the sandbox during repository preparation.
//!
//! Split from `repository_clone` so the module stays within the line limit. The
//! runner owns the cancellation contract: preparation runs while the token
//! daemon is already live, so a daemon failure must be able to interrupt a
//! clone or branch verification that is still waiting on the engine.

use crate::engine::{CancelToken, ContainerExecClient, EngineConnector, ExecMode, ExecRequest};
use crate::error::{ContainerError, PodbotError};

use super::RepositoryCloneRequest;

/// Run Git commands in the clone container.
pub(super) struct GitCommandRunner<'a, C: ContainerExecClient + Sync> {
    pub(super) runtime: &'a tokio::runtime::Handle,
    pub(super) client: &'a C,
    pub(super) request: &'a RepositoryCloneRequest<'a>,
    /// Cancellation shared with the token daemon, so a failure there releases a
    /// pending clone instead of leaving it to finish on its own.
    pub(super) cancel: Option<&'a CancelToken>,
}

impl<C: ContainerExecClient + Sync> GitCommandRunner<'_, C> {
    /// Run `command`, mapping a non-zero exit to [`ContainerError::ExecFailed`].
    pub(super) fn run(&self, command: Vec<String>, label: &str) -> Result<(), PodbotError> {
        let exec_request =
            ExecRequest::new(self.request.container_id, command, ExecMode::Detached)?.with_env(
                Some(vec![
                    format!("GIT_ASKPASS={}", self.request.askpass_path.as_str()),
                    String::from("GIT_TERMINAL_PROMPT=0"),
                ]),
            );

        // Preparation must honour the same cancellation as the agent exec; a
        // pre-check alone would still let a pending clone block the caller.
        let result = match self.cancel {
            Some(token) => EngineConnector::exec_with_cancel(
                self.runtime,
                self.client,
                &exec_request,
                token.clone(),
            )?,
            None => EngineConnector::exec(self.runtime, self.client, &exec_request)?,
        };

        if result.exit_code() != 0 {
            return Err(ContainerError::ExecFailed {
                container_id: String::from(self.request.container_id),
                message: format!("{label} failed with exit code {}", result.exit_code()),
            }
            .into());
        }

        Ok(())
    }
}
