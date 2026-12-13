//! Production entry point for `run_agent`.
//!
//! Resolves the container engine, GitHub App client, clock, environment, and
//! host command runner, then delegates the lifecycle to [`AgentRunner`].
//! Keeping the wiring here leaves the lifecycle code focused on orchestration
//! and keeps validation ahead of every engine or network side effect.

use mockable::{DefaultClock, DefaultEnv};

use crate::api::{CommandOutcome, RunRequest};
use crate::config::AppConfig;
use crate::engine::{SocketResolver, SystemCommandRunner};
use crate::error::Result as PodbotResult;
use crate::github::{OctocrabAppClient, build_app_client, load_private_key};

use super::{
    AgentRunner,
    request::{needs_github_token, reject_remote_clone_engine},
};

/// Run an AI agent in a sandboxed container.
///
/// This is the production entry point. It connects to the container engine,
/// builds the GitHub client when the workspace is cloned, and delegates the
/// lifecycle to [`AgentRunner`].
///
/// # Parameters
/// - `config`: Application configuration supplying the engine endpoint, image,
///   credential families to copy, workspace source, and agent launcher.
/// - `request`: Repository and branch to run the agent against.
///
/// # Returns
/// `CommandOutcome::Success` when the agent exits with status zero, and
/// `CommandOutcome::CommandExit` carrying the agent's own exit code otherwise.
/// Teardown runs on every path, so the container is gone when this returns.
///
/// # Errors
///
/// Returns configuration errors for invalid requests or incomplete GitHub
/// credentials, and container, filesystem, GitHub, or exec errors from the
/// lifecycle.
pub fn run_agent(config: &AppConfig, request: &RunRequest) -> PodbotResult<CommandOutcome> {
    validate_run_inputs(config, request)?;
    // The runtime outlives the agent session and is dropped here, so the whole
    // entry point moves off a caller's Tokio executor when one is active.
    crate::api::run_blocking(move || {
        let runtime = crate::api::create_runtime()?;
        let docker = crate::api::connect_engine(config)?;
        let env = DefaultEnv;
        let clock = DefaultClock;
        let host_runner = SystemCommandRunner;
        let token_client = build_token_client(config, &runtime)?;

        let runner = AgentRunner {
            creator: &docker,
            lifecycle: &docker,
            exec: &docker,
            uploader: &docker,
            host_runner: &host_runner,
            token_client: token_client.as_ref(),
            clock: &clock,
            env: &env,
            runtime: runtime.handle(),
            exec_mode: crate::engine::ExecMode::Attached,
        };
        runner.run(config, request)
    })
}

/// Validate request and configuration before any engine or network work.
///
/// The agent launcher is built here, not just its mode checked: a library
/// caller could otherwise pass an unsupported mode or a custom agent without an
/// executable, and the run would start a sandbox, upload credentials, and clone
/// before failing. Building it up front makes the failure side-effect free.
fn validate_run_inputs(config: &AppConfig, request: &RunRequest) -> PodbotResult<()> {
    crate::api::validate_run_request_for_agent(request)?;
    crate::api::validate_github_config_for_run(config, request)?;
    super::request::agent_command(config)?;
    if needs_github_token(config) {
        config.github.validate()?;
        reject_remote_clone_engine(config, &resolved_engine_endpoint(config))?;
    }
    Ok(())
}

/// Resolve the engine endpoint the same way the connector will, without
/// connecting, so preflight checks inspect the endpoint actually used.
fn resolved_engine_endpoint(config: &AppConfig) -> String {
    let env = DefaultEnv;
    let resolver = SocketResolver::new(&env);
    crate::engine::EngineConnector::resolve_socket(config.engine_socket.as_deref(), &resolver)
}

/// Build the GitHub token client when the workspace is cloned.
fn build_token_client(
    config: &AppConfig,
    runtime: &tokio::runtime::Runtime,
) -> PodbotResult<Option<OctocrabAppClient>> {
    if !needs_github_token(config) {
        return Ok(None);
    }
    config.github.validate()?;
    let (app_id, _installation_id, private_key_path) =
        crate::api::token_daemon::github_credentials(config)?;
    let private_key = load_private_key(private_key_path)?;
    // `build_app_client` spawns a Tower buffer task, so it needs an active
    // runtime context. Entering the runtime is enough; blocking on it would
    // panic when `run_agent` is itself called from a Tokio task.
    let octocrab = {
        let _entered = runtime.enter();
        build_app_client(app_id, private_key)?
    };
    Ok(Some(OctocrabAppClient::new(octocrab)))
}
