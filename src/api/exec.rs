//! Container command execution orchestration.
//!
//! This module provides the stable library-facing exec orchestration API.
//! `ExecRequest` is validated at construction time and then treated as a
//! trusted value object. For simple callers, [`exec`] resolves a connection on
//! demand. Embedders that need to reuse a runtime handle and engine
//! connection can create an [`ExecContext`] and call [`ExecContext::exec`].

use bollard::Docker;
use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::engine::{ContainerExecClient, EngineConnector, SocketResolver};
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
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Optional environment entries in `KEY=value` form.
    env: Option<Vec<String>>,
}

impl std::fmt::Debug for ExecRequest {
    /// Render the request with environment values redacted.
    ///
    /// Environment entries can carry credentials such as API keys. A derived
    /// representation would copy them into any debug log or formatted error.
    /// Serialization is unchanged, so a request round-trips with its real
    /// environment.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExecRequest")
            .field("container", &self.container)
            .field("command", &self.command)
            .field("mode", &self.mode)
            .field("tty", &self.tty)
            .field(
                "env",
                &self
                    .env
                    .as_ref()
                    .map(|entries| format!("<{} entries redacted>", entries.len())),
            )
            .finish()
    }
}

/// Deserialization input routed through the validated request constructor.
#[derive(Deserialize)]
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
    /// Optional environment entries in `KEY=value` form.
    #[serde(default)]
    env: Option<Vec<String>>,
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
            env: None,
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

    /// Return a copy of the request with container environment entries.
    #[must_use]
    pub fn with_env(mut self, env: Vec<String>) -> Self {
        self.env = Some(env).filter(|entries| !entries.is_empty());
        self
    }

    /// Return the configured environment entries.
    #[must_use]
    pub fn env(&self) -> Option<&[String]> {
        self.env.as_deref()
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
            .with_tty(value.tty)
            .with_env(value.env.unwrap_or_default()))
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

/// Reusable exec context for embedders that want to cache engine state.
pub struct ExecContext {
    /// Reusable engine connection so callers avoid reconnecting for each command.
    connector: Docker,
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
            connector,
            runtime_handle: runtime_handle.clone(),
        })
    }

    /// Execute a validated request using the cached connector and runtime.
    ///
    /// # Errors
    ///
    /// Returns the same engine execution errors as [`exec`].
    pub fn exec(&self, request: &ExecRequest) -> PodbotResult<CommandOutcome> {
        exec_with_client(&self.connector, &self.runtime_handle, request)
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
    // The runtime is created, used, and dropped on one thread so a Tokio
    // caller does not panic when the runtime is destroyed.
    super::run_blocking(|| {
        let runtime = super::create_runtime()?;
        let context = ExecContext::connect(config, runtime.handle())?;
        context.exec(request)
    })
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
    .with_tty(request.tty())
    // Environment entries are part of the request contract; dropping them
    // would leave e.g. `GIT_ASKPASS` unset inside the exec session.
    .with_env(request.env().map(<[String]>::to_vec));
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
