//! Container exec lifecycle with attached/detached modes and terminal handling.
//!
//! This module wraps Bollard exec APIs behind a small trait seam so command
//! execution behaviour can be unit-tested without a live daemon.

mod acp_frame;
mod acp_helpers;
mod acp_policy;
mod acp_runtime;
#[cfg(test)]
mod acp_test_support;
mod attached;
mod attached_resize;
pub(crate) mod cancel;
mod helpers;
mod host_io;
mod protocol;
mod result;
mod runtime_helpers;
mod session;
mod terminal;
use std::future::Future;
use std::pin::Pin;

use bollard::exec::{CreateExecOptions, CreateExecResults, ResizeExecOptions, StartExecOptions};
use bollard::{Docker, errors::Error as BollardError};

use self::attached::{run_attached_session_async, wait_for_exit_code_async};
use self::helpers::{
    build_create_exec_options, build_start_exec_options, map_create_exec_error,
    map_start_exec_error, validate_command, validate_required_field,
};
use self::protocol::run_protocol_session_async_with_options;
pub use self::result::ExecResult;
#[cfg(any(feature = "internal", feature = "experimental", test))]
pub(crate) use self::runtime_helpers::block_on_runtime as block_on_runtime_handle;
use self::runtime_helpers::{block_on_runtime, exec_failed};
use self::session::{ExecSessionOptions, protocol_session_options};
use self::terminal::{SystemTerminalSizeProvider, TerminalSizeProvider};
use super::EngineConnector;
use crate::error::PodbotError;

/// Delay in milliseconds between daemon exec-inspect calls while still running.
pub(super) const EXEC_INSPECT_POLL_INTERVAL_MS: u64 = 100;

/// Maximum bytes per `LogOutput` chunk from the daemon for protocol-mode exec
/// sessions. This bounds the per-chunk memory consumption while reducing
/// overhead compared to the default 8 KiB for large protocol messages. A 64 KiB
/// capacity aligns with the stdin read buffer used by the protocol proxy and
/// matches common protocol message sizes.
const PROTOCOL_OUTPUT_CAPACITY: usize = 65_536;

/// Boxed future type returned by [`ContainerExecClient::create_exec`].
pub type CreateExecFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CreateExecResults, BollardError>> + Send + 'a>>;

/// Boxed future type returned by [`ContainerExecClient::start_exec`].
pub type StartExecFuture<'a> = Pin<
    Box<dyn Future<Output = Result<bollard::exec::StartExecResults, BollardError>> + Send + 'a>,
>;

/// Boxed future type returned by [`ContainerExecClient::inspect_exec`].
pub type InspectExecFuture<'a> = Pin<
    Box<
        dyn Future<Output = Result<bollard::models::ExecInspectResponse, BollardError>> + Send + 'a,
    >,
>;

/// Boxed future type returned by [`ContainerExecClient::resize_exec`].
pub type ResizeExecFuture<'a> = Pin<Box<dyn Future<Output = Result<(), BollardError>> + Send + 'a>>;

/// Behaviour required to run and inspect exec sessions.
///
/// This abstraction keeps command execution testable without a live daemon.
pub trait ContainerExecClient {
    /// Create an exec session in a running container.
    fn create_exec(
        &self,
        container_id: &str,
        options: CreateExecOptions<String>,
    ) -> CreateExecFuture<'_>;

    /// Start a previously created exec session.
    fn start_exec(&self, exec_id: &str, options: Option<StartExecOptions>) -> StartExecFuture<'_>;

    /// Inspect an exec session for running status and exit code.
    fn inspect_exec(&self, exec_id: &str) -> InspectExecFuture<'_>;

    /// Resize a running exec pseudo-terminal.
    fn resize_exec(&self, exec_id: &str, options: ResizeExecOptions) -> ResizeExecFuture<'_>;
}

impl ContainerExecClient for Docker {
    fn create_exec(
        &self,
        container_id: &str,
        options: CreateExecOptions<String>,
    ) -> CreateExecFuture<'_> {
        let container_id_owned = String::from(container_id);
        Box::pin(async move { Self::create_exec(self, &container_id_owned, options).await })
    }

    fn start_exec(&self, exec_id: &str, options: Option<StartExecOptions>) -> StartExecFuture<'_> {
        let exec_id_owned = String::from(exec_id);
        Box::pin(async move { Self::start_exec(self, &exec_id_owned, options).await })
    }

    fn inspect_exec(&self, exec_id: &str) -> InspectExecFuture<'_> {
        let exec_id_owned = String::from(exec_id);
        Box::pin(async move { Self::inspect_exec(self, &exec_id_owned).await })
    }

    fn resize_exec(&self, exec_id: &str, options: ResizeExecOptions) -> ResizeExecFuture<'_> {
        let exec_id_owned = String::from(exec_id);
        Box::pin(async move { Self::resize_exec(self, &exec_id_owned, options).await })
    }
}

/// Execution mode for container commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExecMode {
    /// Attach local terminal streams to the exec process.
    Attached,
    /// Start without stream attachment and wait for exit.
    Detached,
    /// Attach streams for protocol proxying with tty permanently disabled.
    Protocol,
}

impl ExecMode {
    /// Whether the mode needs attached streams (protocol never allocates a TTY).
    #[must_use]
    const fn is_attached(self) -> bool {
        matches!(self, Self::Attached | Self::Protocol)
    }

    /// Return true when this mode is protocol-safe (streams attached, tty
    /// permanently disabled).
    #[cfg(any(feature = "internal", test))]
    #[must_use]
    pub const fn is_protocol(self) -> bool {
        matches!(self, Self::Protocol)
    }
}

/// Parameters required to run a command in a running container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest {
    /// Validated target container identifier for daemon calls and errors.
    container_id: String,
    /// Validated argv, retaining argument order and caller-provided contents.
    command: Vec<String>,
    /// Optional exec environment entries as daemon `KEY=value` strings.
    env: Option<Vec<String>>,
    /// Stream-attachment policy for creating and starting the session.
    mode: ExecMode,
    /// Whether attached mode allocates a pseudo-terminal; false for protocol.
    tty: bool,
}

impl ExecRequest {
    /// Create a new command execution request.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::MissingRequired` when `container_id` or `command`
    /// is empty.
    pub fn new(
        container_id: impl Into<String>,
        command: Vec<String>,
        mode: ExecMode,
    ) -> Result<Self, PodbotError> {
        let container_id_value = container_id.into();
        let id = String::from(validate_required_field("container", &container_id_value)?);
        let validated_command = validate_command(command)?;

        Ok(Self {
            container_id: id,
            command: validated_command,
            env: None,
            mode,
            tty: mode == ExecMode::Attached,
        })
    }

    /// Set environment variables in `KEY=value` form.
    #[must_use]
    pub fn with_env(mut self, env: Option<Vec<String>>) -> Self {
        self.env = env.filter(|entries| !entries.is_empty());
        self
    }

    /// Control pseudo-terminal allocation for attached mode.
    ///
    /// Detached and protocol modes always force `tty = false`.
    #[must_use]
    pub const fn with_tty(mut self, tty: bool) -> Self {
        self.tty = matches!(self.mode, ExecMode::Attached) && tty;
        self
    }

    /// Return target container identifier.
    #[must_use]
    pub fn container_id(&self) -> &str {
        &self.container_id
    }

    /// Return command argv entries.
    #[must_use]
    pub fn command(&self) -> &[String] {
        &self.command
    }

    /// Return configured environment variables.
    #[must_use]
    pub fn env(&self) -> Option<&[String]> {
        self.env.as_deref()
    }

    /// Return execution mode.
    #[must_use]
    pub const fn mode(&self) -> ExecMode {
        self.mode
    }

    /// Return pseudo-terminal allocation mode.
    #[must_use]
    pub const fn tty(&self) -> bool {
        self.tty
    }
}

impl EngineConnector {
    /// Execute a command in a running container (async version).
    ///
    /// # Errors
    ///
    /// Returns `ContainerError::ExecFailed` when command execution fails, and
    /// `ConfigError::MissingRequired` when the request is invalid.
    pub async fn exec_async<C: ContainerExecClient>(
        client: &C,
        request: &ExecRequest,
    ) -> Result<ExecResult, PodbotError> {
        Self::exec_async_with_options(client, request, ExecSessionOptions::from_composition()).await
    }

    /// Execute a command in a running container with explicit session options.
    pub(crate) async fn exec_async_with_options<C: ContainerExecClient>(
        client: &C,
        request: &ExecRequest,
        options: ExecSessionOptions,
    ) -> Result<ExecResult, PodbotError> {
        Self::exec_async_with_terminal_size_provider_and_options(
            client,
            request,
            &SystemTerminalSizeProvider,
            options,
        )
        .await
    }

    /// Execute a protocol request without forwarding inherited stdin.
    ///
    /// This hidden seam exists for integration tests that must avoid inheriting
    /// the harness process stdin while still exercising the production
    /// protocol-mode flow.
    #[cfg(test)]
    pub(crate) async fn exec_async_without_protocol_stdin_forwarding<C: ContainerExecClient>(
        client: &C,
        request: &ExecRequest,
    ) -> Result<ExecResult, PodbotError> {
        Self::exec_async_with_options(
            client,
            request,
            ExecSessionOptions::new().with_protocol_stdin_forwarding_disabled(true),
        )
        .await
    }

    /// Execute a command in a running container using a caller runtime handle.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::exec_async`].
    pub fn exec<C: ContainerExecClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        request: &ExecRequest,
    ) -> Result<ExecResult, PodbotError> {
        block_on_runtime(runtime, async { Self::exec_async(client, request).await })
    }

    #[cfg(test)]
    async fn exec_async_with_terminal_size_provider<
        C: ContainerExecClient,
        P: TerminalSizeProvider,
    >(
        client: &C,
        request: &ExecRequest,
        size_provider: &P,
    ) -> Result<ExecResult, PodbotError> {
        Self::exec_async_with_terminal_size_provider_and_options(
            client,
            request,
            size_provider,
            ExecSessionOptions::new(),
        )
        .await
    }

    /// Create, start, dispatch streams, then inspect the exit status.
    async fn exec_async_with_terminal_size_provider_and_options<
        C: ContainerExecClient,
        P: TerminalSizeProvider,
    >(
        client: &C,
        request: &ExecRequest,
        size_provider: &P,
        options: ExecSessionOptions,
    ) -> Result<ExecResult, PodbotError> {
        let create_result = client
            .create_exec(request.container_id(), build_create_exec_options(request))
            .await
            .map_err(|error| map_create_exec_error(request.container_id(), error))?;

        let exec_id = create_result.id;
        let cancel = options.cancel_token();
        let start_result = client
            .start_exec(&exec_id, Some(build_start_exec_options(request)))
            .await
            .map_err(|error| map_start_exec_error(request.container_id(), error))?;

        match (request.mode(), start_result) {
            (ExecMode::Attached, bollard::exec::StartExecResults::Attached { output, input }) => {
                run_attached_session_async(
                    client,
                    request,
                    &exec_id,
                    output,
                    input,
                    size_provider,
                    options.host_stdin_disabled(),
                    cancel.clone(),
                )
                .await?;
            }
            (ExecMode::Protocol, bollard::exec::StartExecResults::Attached { output, input }) => {
                run_protocol_session_async_with_options(
                    request,
                    output,
                    input,
                    protocol_session_options(&options),
                )
                .await?;
            }
            (
                ExecMode::Attached | ExecMode::Protocol,
                bollard::exec::StartExecResults::Detached,
            ) => {
                return Err(exec_failed(
                    request.container_id(),
                    "daemon returned detached start result for requested exec mode",
                ));
            }
            (ExecMode::Detached, bollard::exec::StartExecResults::Attached { .. }) => {
                return Err(exec_failed(
                    request.container_id(),
                    "daemon returned attached start result for detached mode",
                ));
            }
            (ExecMode::Detached, bollard::exec::StartExecResults::Detached) => {}
        }

        let exit_code = inspect_exit_code_until_cancelled(
            cancel.as_ref(),
            request.container_id(),
            wait_for_exit_code_async(client, request.container_id(), &exec_id),
        )
        .await?;
        Ok(ExecResult { exec_id, exit_code })
    }
}

/// Await exit inspection, returning a cancellation error if `cancel` fires first.
///
/// The output stream can close before the token is cancelled (for example when
/// a forced removal closes it while the sandbox otherwise stays up). In that
/// window `wait_for_exit_code_async` polls inspect and never observes the
/// token, so race the whole inspection against cancellation — this also covers
/// a cancellation that arrives after inspection has started.
async fn inspect_exit_code_until_cancelled<F>(
    cancel: Option<&cancel::CancelToken>,
    container_id: &str,
    inspection: F,
) -> Result<i64, PodbotError>
where
    F: std::future::Future<Output = Result<i64, PodbotError>>,
{
    let Some(token) = cancel else {
        return inspection.await;
    };
    tokio::select! {
        biased;
        () = token.cancelled() => Err(exec_failed(
            container_id,
            "exec session was cancelled before exit inspection completed",
        )),
        exit_code = inspection => exit_code,
    }
}

#[cfg(test)]
mod tests;
