//! Production entry point for `run_agent`.
//!
//! Resolves the container engine, GitHub App client, clock, environment, and
//! host command runner, then delegates the lifecycle to [`AgentRunner`].
//! Keeping the wiring here leaves the lifecycle code focused on orchestration
//! and keeps validation ahead of every engine or network side effect.

use mockable::{DefaultClock, DefaultEnv, Env};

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
    let env = DefaultEnv;
    validate_run_inputs(config, request, &env)?;
    // The runtime outlives the agent session and is dropped here, so the whole
    // entry point moves off a caller's Tokio executor when one is active.
    crate::api::run_blocking(move || {
        let runtime = crate::api::create_runtime()?;
        let docker = crate::api::connect_engine(config)?;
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
fn validate_run_inputs(
    config: &AppConfig,
    request: &RunRequest,
    env: &dyn Env,
) -> PodbotResult<()> {
    crate::api::validate_run_request_for_agent(request)?;
    crate::api::validate_github_config_for_run(config, request)?;
    super::request::agent_command(config)?;
    if needs_github_token(config) {
        config.github.validate()?;
        reject_remote_clone_engine(config, &resolved_engine_endpoint(config, env))?;
    }
    Ok(())
}

/// Resolve the engine endpoint the same way the connector will, without
/// connecting, so preflight checks inspect the endpoint actually used.
fn resolved_engine_endpoint(config: &AppConfig, env: &dyn Env) -> String {
    let resolver = SocketResolver::new(env);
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

#[cfg(test)]
mod tests {
    //! Tests that run-input validation reads the engine endpoint from the
    //! injected environment rather than the ambient process environment.

    use mockable::MockEnv;
    use rstest::rstest;

    use super::*;
    use crate::config::{GitHubConfig, WorkspaceConfig, WorkspaceSource};
    use crate::error::{ConfigError, PodbotError};

    /// A complete GitHub clone configuration that passes credential checks.
    fn clone_config() -> AppConfig {
        AppConfig {
            workspace: WorkspaceConfig {
                source: WorkspaceSource::GithubClone,
                ..WorkspaceConfig::default()
            },
            github: GitHubConfig {
                app_id: Some(1),
                installation_id: Some(2),
                private_key_path: Some(camino::Utf8PathBuf::from("/keys/app.pem")),
            },
            ..AppConfig::default()
        }
    }

    /// An environment that returns `value` for `DOCKER_HOST` only.
    fn docker_host_env(value: &'static str) -> MockEnv {
        let mut env = MockEnv::new();
        env.expect_string()
            .returning(move |key| (key == "DOCKER_HOST").then(|| String::from(value)));
        env
    }

    #[rstest]
    fn remote_engine_preflight_uses_the_injected_environment() {
        let env = docker_host_env("tcp://10.0.0.2:2375");
        let request = RunRequest::new("owner/name", "main").expect("request should be valid");

        let result = validate_run_inputs(&clone_config(), &request, &env);

        assert!(
            matches!(
                result,
                Err(PodbotError::Config(ConfigError::InvalidValue {
                    ref field,
                    ref reason,
                })) if field == "workspace.source" && reason.contains("remote")
            ),
            "a remote engine from the injected environment must be refused, got {result:?}"
        );
    }

    #[rstest]
    fn local_engine_from_the_injected_environment_passes_preflight() {
        let env = docker_host_env("unix:///run/podbot.sock");
        let request = RunRequest::new("owner/name", "main").expect("request should be valid");

        validate_run_inputs(&clone_config(), &request, &env)
            .expect("a local socket in the injected environment should pass preflight");
    }
}
