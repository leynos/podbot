//! Container command execution orchestration.
//!
//! This module provides the stable library-facing exec orchestration API.
//! `ExecRequest` is validated at construction time and then treated as a
//! trusted value object. For simple callers, [`exec`] resolves a connection on
//! demand. Embedders that need to reuse a runtime handle and engine
//! connection can create an [`ExecContext`] and call [`ExecContext::exec`].

use bollard::Docker;
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions};
use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::engine::{
    ContainerExecClient, CreateExecFuture, EngineConnector, InspectExecFuture, ResizeExecFuture,
    SocketResolver, StartExecFuture,
};
use crate::error::{ConfigError, PodbotError, Result as PodbotResult};

use super::CommandOutcome;

/// Stable execution mode for container commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ExecMode {
    /// Attach local stdin/stdout/stderr to the exec process.
    Attached,
    /// Start without stream attachment and wait for exit.
    Detached,
    /// Attach streams but permanently disable TTY allocation.
    Protocol,
}

impl From<ExecMode> for crate::engine::ExecMode {
    fn from(value: ExecMode) -> Self {
        match value {
            ExecMode::Attached => Self::Attached,
            ExecMode::Detached => Self::Detached,
            ExecMode::Protocol => Self::Protocol,
        }
    }
}

/// Stable request type for executing a command in a running container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ExecRequestDef")]
pub struct ExecRequest {
    /// Non-blank container identifier retained after request validation.
    container: String,
    /// Argument vector with a non-blank executable as its first element.
    command: Vec<String>,
    /// Stream attachment policy used when starting the container process.
    mode: ExecMode,
    /// TTY preference normalized to false outside attached mode.
    tty: bool,
}

/// Deserialization input routed through the validated request constructor.
#[derive(Debug, Deserialize)]
struct ExecRequestDef {
    /// Unvalidated container identifier; blank values fail conversion.
    container: String,
    /// Unvalidated argv; conversion rejects an empty vector or executable.
    command: Vec<String>,
    /// Attachment policy, defaulting to attached when absent from the input.
    #[serde(default = "default_exec_mode")]
    mode: ExecMode,
    /// TTY preference, defaulting to false and normalized during conversion.
    #[serde(default)]
    tty: bool,
}

impl ExecRequest {
    /// Build a new exec request with attached mode and no TTY by default.
    ///
    /// Note: The API layer defaults `tty` to `false` for all modes, including
    /// `Attached`. The engine layer defaults `tty` to `true` for `Attached`
    /// mode. Call `.with_tty(true)` explicitly if a pseudo-terminal is
    /// required.
    ///
    /// # Errors
    ///
    /// Returns `PodbotError::Config` when `validate()` rejects the
    /// request because:
    /// - the container identifier is blank
    /// - the command vector is empty
    /// - `command[0]` is blank
    ///
    /// # Examples
    ///
    /// ```rust
    /// use podbot::api::ExecRequest;
    ///
    /// let request = ExecRequest::new("sandbox", vec![String::from("echo")])?;
    /// assert_eq!(request.container(), "sandbox");
    /// # Ok::<(), podbot::error::PodbotError>(())
    /// ```
    pub fn new(container: impl Into<String>, command: Vec<String>) -> Result<Self, PodbotError> {
        let request = Self {
            container: container.into(),
            command,
            mode: ExecMode::Attached,
            tty: false,
        };
        request.validate()?;
        Ok(request)
    }

    /// Return the target container identifier.
    #[must_use]
    pub fn container(&self) -> &str {
        &self.container
    }

    /// Return the command argv.
    #[must_use]
    pub fn command(&self) -> &[String] {
        &self.command
    }

    /// Return the requested execution mode.
    #[must_use]
    pub const fn mode(&self) -> ExecMode {
        self.mode
    }

    /// Return whether TTY allocation was requested.
    #[must_use]
    pub const fn tty(&self) -> bool {
        self.tty
    }

    /// Return a copy of the request with a different execution mode.
    #[must_use]
    pub const fn with_mode(mut self, mode: ExecMode) -> Self {
        self.mode = mode;
        self.tty = normalized_tty(mode, self.tty);
        self
    }

    /// Return a copy of the request with an updated TTY preference.
    #[must_use]
    pub const fn with_tty(mut self, tty: bool) -> Self {
        self.tty = normalized_tty(self.mode, tty);
        self
    }

    /// Reject missing execution inputs before engine calls; an empty argv fails.
    fn validate(&self) -> Result<(), PodbotError> {
        if self.container.trim().is_empty() {
            return Err(PodbotError::from(ConfigError::MissingRequired {
                field: String::from("container"),
            }));
        }
        if self.command.is_empty() {
            return Err(PodbotError::from(ConfigError::MissingRequired {
                field: String::from("command"),
            }));
        }
        if self
            .command
            .first()
            .is_some_and(|executable| executable.trim().is_empty())
        {
            return Err(PodbotError::from(ConfigError::MissingRequired {
                field: String::from("command[0]"),
            }));
        }
        Ok(())
    }
}

impl TryFrom<ExecRequestDef> for ExecRequest {
    type Error = PodbotError;

    fn try_from(value: ExecRequestDef) -> Result<Self, Self::Error> {
        Ok(Self::new(value.container, value.command)?
            .with_mode(value.mode)
            .with_tty(value.tty))
    }
}

/// Keep modes omitted from deserialized input aligned with the attached constructor default.
const fn default_exec_mode() -> ExecMode {
    ExecMode::Attached
}

/// Permit TTY only for attached streams; protocol mode always yields false.
const fn normalized_tty(mode: ExecMode, tty: bool) -> bool {
    matches!(mode, ExecMode::Attached) && tty
}

/// Engine client owned by [`ExecContext`]; test builds may inject a client.
enum ExecBackend {
    /// Real container engine connection resolved by [`ExecContext::connect`].
    Docker(Docker),
    /// Test-only injected client used by [`ExecContext::with_client_for_tests`].
    #[cfg(any(feature = "internal", test))]
    Injected(Box<dyn ContainerExecClient + Send + Sync>),
}

impl ContainerExecClient for ExecBackend {
    fn create_exec(&self, id: &str, options: CreateExecOptions<String>) -> CreateExecFuture<'_> {
        match self {
            Self::Docker(docker) => ContainerExecClient::create_exec(docker, id, options),
            #[cfg(any(feature = "internal", test))]
            Self::Injected(client) => client.create_exec(id, options),
        }
    }
    fn start_exec(&self, id: &str, options: Option<StartExecOptions>) -> StartExecFuture<'_> {
        match self {
            Self::Docker(docker) => ContainerExecClient::start_exec(docker, id, options),
            #[cfg(any(feature = "internal", test))]
            Self::Injected(client) => client.start_exec(id, options),
        }
    }
    fn inspect_exec(&self, id: &str) -> InspectExecFuture<'_> {
        match self {
            Self::Docker(docker) => ContainerExecClient::inspect_exec(docker, id),
            #[cfg(any(feature = "internal", test))]
            Self::Injected(client) => client.inspect_exec(id),
        }
    }
    fn resize_exec(&self, id: &str, options: ResizeExecOptions) -> ResizeExecFuture<'_> {
        match self {
            Self::Docker(docker) => ContainerExecClient::resize_exec(docker, id, options),
            #[cfg(any(feature = "internal", test))]
            Self::Injected(client) => client.resize_exec(id, options),
        }
    }
}

/// Reusable exec context for embedders that want to cache engine state;
/// clones the runtime handle without owning it, and `exec` blocks until
/// completion. The context is the reusable path for repeated execution.
pub struct ExecContext {
    /// Reusable engine backend so callers avoid reconnecting for each command.
    backend: ExecBackend,
    /// Caller-owned runtime handle used to drive asynchronous engine operations.
    runtime_handle: tokio::runtime::Handle,
}

impl ExecContext {
    /// Resolve and connect an engine client using the supplied runtime handle.
    ///
    /// # Errors
    ///
    /// Returns the same connection errors as [`exec`].
    pub fn connect(
        config: &AppConfig,
        runtime_handle: &tokio::runtime::Handle,
    ) -> PodbotResult<Self> {
        let env = mockable::DefaultEnv;
        let resolver = SocketResolver::new(&env);
        let connector =
            EngineConnector::connect_with_fallback(config.engine_socket.as_deref(), &resolver)?;

        Ok(Self {
            backend: ExecBackend::Docker(connector),
            runtime_handle: runtime_handle.clone(),
        })
    }

    /// Build a behavioural-test context around an injected client.
    /// Not stable API; exists for behavioural tests and exercises real request
    /// conversion, outcome mapping, and blocking dispatch through
    /// [`ExecContext::exec`], but not [`ExecContext::connect`] or real Docker
    /// connectivity. For example,
    /// `ExecContext::with_client_for_tests(mock_client, runtime.handle())`.
    #[cfg(any(feature = "internal", test))]
    #[doc(hidden)]
    #[must_use]
    pub fn with_client_for_tests<C>(client: C, runtime_handle: &tokio::runtime::Handle) -> Self
    where
        C: ContainerExecClient + Send + Sync + 'static,
    {
        Self {
            backend: ExecBackend::Injected(Box::new(client)),
            runtime_handle: runtime_handle.clone(),
        }
    }

    /// Execute a validated request using the cached backend and runtime.
    ///
    /// # Errors
    ///
    /// Returns the same engine execution errors as [`exec`].
    pub fn exec(&self, request: &ExecRequest) -> PodbotResult<CommandOutcome> {
        exec_with_client(&self.backend, &self.runtime_handle, request)
    }
}

/// Execute a command in a running container.
///
/// This convenience API creates a runtime and engine connection per call.
/// Embedders that need to reuse those resources should prefer [`ExecContext`].
///
/// # Errors
///
/// Returns non-exhaustive `PodbotError` variants from multiple stages:
/// - `super::create_runtime()` may return runtime creation failures before any
///   engine work starts
/// - [`ExecContext::connect`] may return connection-related failures while
///   resolving and opening the engine client for the per-call context
/// - `ContainerError::ExecFailed` if command execution fails.
///
/// # Examples
///
/// ```rust,no_run
/// use podbot::api::{ExecRequest, exec};
/// use podbot::config::AppConfig;
///
/// let config = AppConfig::default();
/// let request = ExecRequest::new("sandbox", vec![String::from("echo"), String::from("hello")])?;
/// let result = exec(&config, &request);
/// let _ = result;
/// # Ok::<(), podbot::error::PodbotError>(())
/// ```
pub fn exec(config: &AppConfig, request: &ExecRequest) -> PodbotResult<CommandOutcome> {
    let runtime = super::create_runtime()?;
    let context = ExecContext::connect(config, runtime.handle())?;
    context.exec(request)
}

/// Execute a command using a pre-connected engine client and runtime handle.
///
/// Use this helper from crate-internal adapters and test harnesses that
/// already own a connector implementation and `Tokio` runtime handle.
/// External embedders should prefer [`exec`] or [`ExecContext`].
///
/// # Errors
///
/// Returns the same engine execution and request-conversion errors as [`exec`].
pub(crate) fn exec_with_client<C: ContainerExecClient + Sync>(
    connector: &C,
    runtime_handle: &tokio::runtime::Handle,
    request: &ExecRequest,
) -> PodbotResult<CommandOutcome> {
    exec_with_host_stdin(connector, runtime_handle, request, HostStdin::Inherit)
}

/// Where an exec session reads host stdin from.
#[derive(Clone, Copy)]
enum HostStdin {
    /// The process's real stdin, as in production.
    Inherit,
    /// An empty reader, for in-process integration tests.
    #[cfg(feature = "internal")]
    Empty,
}

/// Run `request` through `connector` with the chosen host stdin.
fn exec_with_host_stdin<C: ContainerExecClient + Sync>(
    connector: &C,
    runtime_handle: &tokio::runtime::Handle,
    request: &ExecRequest,
    host_stdin: HostStdin,
) -> PodbotResult<CommandOutcome> {
    exec_with_runner(request, |engine_request| {
        let result = match host_stdin {
            HostStdin::Inherit => EngineConnector::exec(runtime_handle, connector, engine_request),
            #[cfg(feature = "internal")]
            HostStdin::Empty => {
                EngineConnector::exec_without_host_stdin(runtime_handle, connector, engine_request)
            }
        };
        result.map(|executed| executed.exit_code())
    })
}

/// Convert `request`, run it through `run`, and map the exit code to an outcome.
fn exec_with_runner(
    request: &ExecRequest,
    run: impl FnOnce(&crate::engine::ExecRequest) -> PodbotResult<i64>,
) -> PodbotResult<CommandOutcome> {
    let engine_request = crate::engine::ExecRequest::new(
        request.container(),
        request.command().to_vec(),
        request.mode().into(),
    )?
    .with_tty(request.tty());
    let exit_code = run(&engine_request)?;

    if exit_code == 0 {
        Ok(CommandOutcome::Success)
    } else {
        Ok(CommandOutcome::CommandExit { code: exit_code })
    }
}

/// Execute a command using a pre-connected engine client during internal tests.
#[cfg(feature = "internal")]
#[doc(hidden)]
pub fn exec_with_client_for_tests<C: ContainerExecClient + Sync>(
    connector: &C,
    runtime_handle: &tokio::runtime::Handle,
    request: &ExecRequest,
) -> PodbotResult<CommandOutcome> {
    exec_with_host_stdin(connector, runtime_handle, request, HostStdin::Empty)
}
