//! `podbot` application entry point.
//!
//! This binary is a thin CLI adapter over the `podbot` library. It handles
//! argument parsing via Clap, operator-facing output formatting, and process
//! exit code conversion. All business logic lives in `podbot::api`.
//!
//! Configuration is loaded with layered precedence via `OrthoConfig`:
//! 1. Application defaults
//! 2. Configuration file (`~/.config/podbot/config.toml` or path from `PODBOT_CONFIG_PATH`)
//! 3. Environment variables (`PODBOT_*`)
//! 4. Command-line arguments

#![deny(rustdoc::missing_crate_level_docs)]

use std::io::IsTerminal;

use clap::Parser;
use eyre::{Report, Result as EyreResult};
use mockable::DefaultClock;
use podbot::api::{CommandOutcome, ExecMode, ExecRequest};
#[cfg(feature = "experimental")]
use podbot::cli::StopArgs;
use podbot::cli::{Cli, Commands, ExecArgs, HostArgs, TokenDaemonArgs};
use podbot::config::{AppConfig, load_config};
use podbot::error::ConfigError;
use podbot::error::Result as PodbotResult;

/// Environment variable that opts the CLI into tracing diagnostics.
const DIAGNOSTIC_LOG_ENV: &str = "PODBOT_LOG";

/// Application entry point.
///
/// Loads configuration with layered precedence via `OrthoConfig`, then dispatches
/// to the appropriate subcommand handler.
///
/// Uses `eyre::Result` as the return type to provide human-readable error reports
/// with backtraces when available.
fn main() -> EyreResult<()> {
    // Parse CLI first (for subcommand dispatch and global options).
    let cli = Cli::parse();
    init_diagnostics(&mockable::DefaultEnv)?;

    // Load configuration with layered precedence: defaults < file < env < CLI.
    // The CLI is passed to extract --config, --engine-socket, and --image.
    let options = cli.config_load_options();
    let config = load_config(&options).map_err(Report::from)?;
    match run(&cli, &config) {
        Ok(CommandOutcome::Success) => Ok(()),
        Ok(CommandOutcome::CommandExit { code }) => {
            std::process::exit(normalize_process_exit_code(code))
        }
        Err(error) => Err(Report::from(error)),
    }
}

/// Install the opt-in tracing subscriber used for operator diagnostics.
///
/// `PODBOT_LOG` accepts `error`, `warn`, `info`, `debug`, or `trace`. Unset,
/// empty, or `off` leaves tracing disabled, preserving the CLI's quiet default.
/// Diagnostics are written to stderr so protocol traffic on stdout is never
/// corrupted. For example, `PODBOT_LOG=debug podbot exec ...` reports why
/// terminal-size detection returned no dimensions.
///
/// The environment reader is injected so tests never read or change the
/// process environment.
///
/// # Errors
///
/// Returns an error when `PODBOT_LOG` is set to an unrecognised level or when
/// another global subscriber is already installed.
fn init_diagnostics<E: mockable::Env>(env: &E) -> EyreResult<()> {
    let configured = env.string(DIAGNOSTIC_LOG_ENV);
    let Some(level) = parse_diagnostic_level(configured.as_deref())? else {
        return Ok(());
    };
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .finish();
    tracing::subscriber::set_global_default(subscriber).map_err(Report::from)
}

/// Parse a `PODBOT_LOG` value into a tracing level.
///
/// For example, `Some("DEBUG")` yields `Some(Level::DEBUG)`, while `None`,
/// `Some("")`, and `Some("off")` yield `None`.
fn parse_diagnostic_level(value: Option<&str>) -> EyreResult<Option<tracing::Level>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "off" => Ok(None),
        "error" => Ok(Some(tracing::Level::ERROR)),
        "warn" => Ok(Some(tracing::Level::WARN)),
        "info" => Ok(Some(tracing::Level::INFO)),
        "debug" => Ok(Some(tracing::Level::DEBUG)),
        "trace" => Ok(Some(tracing::Level::TRACE)),
        other => eyre::bail!(
            "{DIAGNOSTIC_LOG_ENV} must be error, warn, info, debug, trace or off; got {other:?}"
        ),
    }
}

/// Execute the CLI command, returning domain-specific errors.
///
/// Keeps semantic errors inside the run loop so the CLI boundary owns
/// conversion to `eyre::Report`.
fn run(cli: &Cli, config: &AppConfig) -> PodbotResult<CommandOutcome> {
    match &cli.command {
        Commands::Run(args) => {
            let request = args.to_run_request().inspect_err(|error| {
                tracing::warn!(
                    operation = "run",
                    repository = args.repo,
                    branch = args.branch,
                    %error,
                    "failed to build run request from CLI arguments"
                );
            })?;
            run_agent_cli(config, &request)
        }
        Commands::Host(_args) => {
            // TODO: Re-enable `host_agent_cli` once it emits diagnostics to
            // stderr only and cannot corrupt stdout protocol traffic.
            Err(ConfigError::InvalidValue {
                field: String::from("command"),
                reason: String::from(
                    "the host subcommand is temporarily disabled until host_agent_cli writes diagnostics to stderr only",
                ),
            }
            .into())
        }
        Commands::TokenDaemon(args) => run_token_daemon_cli(config, args),
        #[cfg(feature = "experimental")]
        Commands::Ps => list_containers_cli(config),
        #[cfg(not(feature = "experimental"))]
        Commands::Ps => experimental_only("ps"),
        #[cfg(feature = "experimental")]
        Commands::Stop(args) => stop_container_cli(config, args),
        #[cfg(not(feature = "experimental"))]
        Commands::Stop(_args) => experimental_only("stop"),
        Commands::Exec(args) => exec_in_container_cli(config, args),
    }
}

/// CLI adapter for running an AI agent in a sandboxed container.
fn run_agent_cli(
    config: &AppConfig,
    request: &podbot::api::RunRequest,
) -> PodbotResult<CommandOutcome> {
    print_run_agent_start(config, request);
    run_agent_api_with_observability(config, request, &DefaultClock)
}

/// Show the selected run settings to the operator before request validation.
/// For example, a supplied image prints `Using image:` followed by its value.
#[expect(clippy::print_stdout, reason = "CLI output is the intended behaviour")]
fn print_run_agent_start(config: &AppConfig, request: &podbot::api::RunRequest) {
    println!(
        "Running {:?} agent in {:?} mode for repository {} on branch {}",
        config.agent.kind,
        config.agent.mode,
        request.repository(),
        request.branch()
    );
    if let Some(ref socket) = config.engine_socket {
        println!("Using engine socket: {socket}");
    }
    if let Some(ref image) = config.image {
        println!("Using image: {image}");
    }
}

/// Measure the API result with an injected clock; failed validation is recorded too.
/// For example, failed validation increments the failure counter and returns its error.
fn run_agent_api_with_observability(
    config: &AppConfig,
    request: &podbot::api::RunRequest,
    clock: &dyn mockable::Clock,
) -> PodbotResult<CommandOutcome> {
    debug_run_agent_validation_started(request);
    let started_at = clock.utc();
    let result =
        run_agent_api(config, request).inspect_err(|error| warn_run_agent_failed(request, error));
    let elapsed = clock
        .utc()
        .signed_duration_since(started_at)
        .to_std()
        .unwrap_or_default();
    record_run_agent_metrics(&result, elapsed);
    let outcome = result?;
    debug_run_agent_completed(request);
    Ok(outcome)
}

/// Correlate the start of run validation with its repository and branch.
/// With a debug-enabled subscriber, a request emits repository and branch validation fields.
fn debug_run_agent_validation_started(request: &podbot::api::RunRequest) {
    tracing::debug!(
        operation = "run_agent",
        repository = request.repository(),
        branch = request.branch(),
        "validating run request before agent orchestration"
    );
}

/// Attach request context to a validation failure without changing its domain error.
/// With a warning-enabled subscriber, an invalid branch emits its validation error.
fn warn_run_agent_failed(request: &podbot::api::RunRequest, error: &podbot::error::PodbotError) {
    tracing::warn!(
        operation = "run_agent",
        repository = request.repository(),
        branch = request.branch(),
        %error,
        "run_agent validation failed for run request"
    );
}

/// Record successful API completion without implying an agent was started.
/// With a debug-enabled subscriber, validation success emits `outcome = "success"`.
fn debug_run_agent_completed(request: &podbot::api::RunRequest) {
    tracing::debug!(
        operation = "run_agent",
        repository = request.repository(),
        branch = request.branch(),
        outcome = "success",
        "run_agent completed successfully"
    );
}

/// Count run API outcomes, including validation and feature-gate failures.
/// Record elapsed seconds; any `Err` uses failure labels. Pre-API request errors are excluded.
fn record_run_agent_metrics(result: &PodbotResult<CommandOutcome>, elapsed: std::time::Duration) {
    let status = if result.is_ok() { "success" } else { "failure" };
    metrics::counter!(
        "podbot.run_agent.validation.total",
        "operation" => "run_agent",
        "status" => status,
    )
    .increment(1);
    metrics::histogram!(
        "podbot.run_agent.validation.duration_seconds",
        "operation" => "run_agent",
        "status" => status,
    )
    .record(elapsed.as_secs_f64());
}

/// CLI adapter for hosted app-server execution.
#[expect(
    dead_code,
    reason = "temporarily disabled until stdout-safe hosting diagnostics are implemented"
)]
#[expect(clippy::print_stdout, reason = "CLI output is the intended behaviour")]
fn host_agent_cli(config: &AppConfig, _args: &HostArgs) -> CommandOutcome {
    println!(
        "Hosting {:?} agent in {:?} mode",
        config.agent.kind, config.agent.mode
    );
    println!("Hosted agent orchestration not yet implemented.");
    CommandOutcome::CommandExit { code: 1 }
}

/// CLI adapter for the token refresh daemon.
#[expect(clippy::print_stdout, reason = "CLI output is the intended behaviour")]
fn run_token_daemon_cli(
    config: &AppConfig,
    args: &TokenDaemonArgs,
) -> PodbotResult<CommandOutcome> {
    println!("Starting token daemon for container {}", args.container_id);
    let result = run_token_daemon_api(config, &args.container_id)?;
    println!("Token daemon stopped.");
    Ok(result)
}

/// CLI adapter for listing running podbot containers.
#[cfg(feature = "experimental")]
#[expect(clippy::print_stdout, reason = "CLI output is the intended behaviour")]
fn list_containers_cli(config: &AppConfig) -> PodbotResult<CommandOutcome> {
    let containers = list_containers_api(config)?;
    println!("{}", podbot::cli::render_container_table(&containers));
    Ok(CommandOutcome::Success)
}

/// CLI adapter for stopping a running container.
#[cfg(feature = "experimental")]
#[expect(clippy::print_stdout, reason = "CLI output is the intended behaviour")]
fn stop_container_cli(config: &AppConfig, args: &StopArgs) -> PodbotResult<CommandOutcome> {
    let outcome = stop_container_api(config, &args.container)?;
    println!("Stopped container {}", args.container);
    Ok(outcome)
}

/// CLI adapter for executing a command in a running container.
///
/// Performs terminal detection, builds the library-owned exec request, and
/// delegates engine connection and execution to `podbot::api::exec`.
fn exec_in_container_cli(config: &AppConfig, args: &ExecArgs) -> PodbotResult<CommandOutcome> {
    let mode = if args.detach {
        ExecMode::Detached
    } else {
        ExecMode::Attached
    };
    let tty = !args.detach && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let request = ExecRequest::new(&args.container, args.command.clone())?
        .with_mode(mode)
        .with_tty(tty);

    podbot::api::exec(config, &request)
}

/// Normalize container exit codes to process exit codes.
///
/// Container engines can report values outside the platform shell convention.
/// podbot preserves values in the `0..=255` range, maps negative values to `1`,
/// and clamps oversized values to `255`.
fn normalize_process_exit_code(code: i64) -> i32 {
    const MAX_PROCESS_EXIT_CODE: i64 = u8::MAX as i64;

    if code < 0 {
        return 1;
    }
    if code > MAX_PROCESS_EXIT_CODE {
        return i32::from(u8::MAX);
    }

    i32::try_from(code).unwrap_or(1)
}

/// Build the `experimental`-feature-gate error for the given command name.
#[cfg(not(feature = "experimental"))]
fn experimental_only_error(command: &str) -> podbot::error::PodbotError {
    ConfigError::InvalidValue {
        field: String::from("command"),
        reason: format!("the {command} command requires feature = \"experimental\""),
    }
    .into()
}

/// Returns an `experimental`-feature-gate error for the given command name.
#[cfg(not(feature = "experimental"))]
fn experimental_only(command: &str) -> PodbotResult<CommandOutcome> {
    Err(experimental_only_error(command))
}

/// Delegate run-request validation to the experimental library API.
/// For example, an `owner/name` request with default settings returns `Success`.
#[cfg(feature = "experimental")]
fn run_agent_api(
    config: &AppConfig,
    request: &podbot::api::RunRequest,
) -> PodbotResult<CommandOutcome> {
    podbot::api::run_agent(config, request)
}

/// Reject run requests when experimental APIs are unavailable.
/// For example, a run request returns an `InvalidValue` feature-gate error.
#[cfg(not(feature = "experimental"))]
fn run_agent_api(
    _config: &AppConfig,
    _request: &podbot::api::RunRequest,
) -> PodbotResult<CommandOutcome> {
    experimental_only("run")
}

/// Delegate token-daemon requests to the experimental library API.
/// For example, the daemon refreshes tokens until the operator interrupts it.
///
/// Signal handling belongs to the process entry point, not the library: the
/// library receives only a shutdown handle, so embedding it does not change
/// the host process's `SIGINT` or `SIGTERM` dispositions.
#[cfg(feature = "experimental")]
fn run_token_daemon_api(config: &AppConfig, container_id: &str) -> PodbotResult<CommandOutcome> {
    let shutdown = podbot::api::DaemonShutdown::new();
    spawn_daemon_signals(shutdown.clone());
    podbot::api::run_token_daemon(config, container_id, shutdown)
}

/// Stop the daemon when the operator or the service manager asks it to.
///
/// The watchers run on a dedicated thread with their own runtime: the daemon
/// owns its runtime internally, so there is no ambient runtime to spawn onto
/// here.
#[cfg(feature = "experimental")]
fn spawn_daemon_signals(shutdown: podbot::api::DaemonShutdown) {
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            // Without a runtime the daemon still stops on its own deadlines;
            // only signal-driven shutdown is lost.
            return;
        };
        runtime.block_on(async move {
            wait_for_shutdown_signal().await;
            shutdown.shutdown();
        });
    });
}

/// Wait for `SIGTERM`, which is how systemd asks the daemon to exit.
#[cfg(all(feature = "experimental", unix))]
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};

    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ctrl_c = tokio::signal::ctrl_c() => {}
                // `recv` resolves only when the signal arrives; the value
                // itself carries no information beyond that.
                _terminate = terminate.recv() => {}
            }
        }
        // Registration fails only when the runtime has no signal driver, in
        // which case Ctrl-C is the only remaining operator signal.
        Err(_) => {
            let _ctrl_c = tokio::signal::ctrl_c().await;
        }
    }
}

/// Wait for Ctrl-C where the platform exposes no `SIGTERM`.
#[cfg(all(feature = "experimental", not(unix)))]
async fn wait_for_shutdown_signal() {
    let _ctrl_c = tokio::signal::ctrl_c().await;
}

/// Reject token-daemon requests when experimental APIs are unavailable.
/// For example, container `sandbox` returns an `InvalidValue` feature-gate error.
#[cfg(not(feature = "experimental"))]
fn run_token_daemon_api(_config: &AppConfig, _container_id: &str) -> PodbotResult<CommandOutcome> {
    experimental_only("token-daemon")
}

/// Delegate container-list requests to the experimental library API.
/// For example, an empty engine returns an empty vector, rendered as an empty state.
#[cfg(feature = "experimental")]
fn list_containers_api(config: &AppConfig) -> PodbotResult<Vec<podbot::api::ContainerSummary>> {
    podbot::api::list_containers(config)
}

/// Delegate container-stop requests to the experimental library API.
/// For example, stopping a managed running container returns `Success`.
#[cfg(feature = "experimental")]
fn stop_container_api(config: &AppConfig, container: &str) -> PodbotResult<CommandOutcome> {
    podbot::api::stop_container(config, container)
}

#[cfg(test)]
#[path = "bin_tests/main_tests.rs"]
mod tests;
