//! Given/when/then steps for library boundary scenarios.
//!
//! Provides `given` and `when` step definitions that configure mock
//! environments, construct library-facing load options, invoke exec
//! orchestration with mock clients, and call stub orchestration functions.

use std::sync::Arc;

use bollard::container::LogOutput;
use futures_util::stream;
use mockable::MockEnv;
use mockall::mock;
use podbot::api::{CommandOutcome, ExecContext, ExecMode, ExecRequest, RunRequest};
#[cfg(feature = "experimental")]
use podbot::api::{list_containers, run_agent, run_token_daemon, stop_container};
#[cfg(feature = "experimental")]
use podbot::config::AppConfig;
use podbot::config::{ConfigLoadOptions, ConfigOverrides, load_config_with_env};
use podbot::engine::{
    ContainerExecClient, CreateExecFuture, InspectExecFuture, ResizeExecFuture, StartExecFuture,
};
use rstest_bdd_macros::{given, when};

use super::StepResult;
#[cfg(feature = "experimental")]
use super::state::StubOutcomes;
use super::state::{ConfigResult, ExecParameters, LibraryBoundaryState, LibraryResult};

mock! {
    #[derive(Debug)]
    LibExecClient {}

    impl ContainerExecClient for LibExecClient {
        fn create_exec(&self, container_id: &str, options: bollard::exec::CreateExecOptions<String>) -> CreateExecFuture<'_>;
        fn start_exec(&self, exec_id: &str, options: Option<bollard::exec::StartExecOptions>) -> StartExecFuture<'_>;
        fn inspect_exec(&self, exec_id: &str) -> InspectExecFuture<'_>;
        fn resize_exec(&self, exec_id: &str, options: bollard::exec::ResizeExecOptions) -> ResizeExecFuture<'_>;
    }
}

#[given("a mock environment with engine socket configured")]
fn given_mock_env_with_engine_socket(library_boundary_state: &LibraryBoundaryState) {
    library_boundary_state
        .engine_socket_override
        .set(String::from("unix:///test/podbot.sock"));
}

#[given("explicit load options without config file discovery")]
fn given_explicit_load_options(library_boundary_state: &LibraryBoundaryState) {
    // Defaults already configured; nothing extra needed.
    let _ = library_boundary_state;
}

#[given("a mock container engine client")]
fn given_mock_engine_client(library_boundary_state: &LibraryBoundaryState) {
    library_boundary_state.create_exec_should_fail.set(false);
}

#[given("exec parameters for an attached echo command")]
fn given_exec_params(library_boundary_state: &LibraryBoundaryState) {
    library_boundary_state.exec_parameters.set(ExecParameters {
        container: String::from("lib-sandbox"),
        command: vec![String::from("echo"), String::from("hello")],
        mode: ExecMode::Attached,
        tty: false,
    });
}

#[given("a run request for repository {repository} and branch {branch}")]
fn given_run_request(
    library_boundary_state: &LibraryBoundaryState,
    repository: String,
    branch: String,
) -> StepResult<()> {
    let request = RunRequest::new(repository, branch).map_err(|e| e.to_string())?;
    library_boundary_state.run_request.set(request);
    Ok(())
}

#[given("a mock container engine client that fails on create exec")]
fn given_failing_mock_client(library_boundary_state: &LibraryBoundaryState) {
    library_boundary_state.create_exec_should_fail.set(true);
}

#[when("the library configuration loader is called")]
fn when_config_loader_called(library_boundary_state: &LibraryBoundaryState) {
    let socket = library_boundary_state.engine_socket_override.get();

    let mut mock_env = MockEnv::new();
    mock_env.expect_string().returning(|_| None);

    let options = ConfigLoadOptions {
        config_path_hint: None,
        discover_config: false,
        overrides: ConfigOverrides {
            engine_socket: socket,
            image: None,
            agent_kind: None,
            agent_mode: None,
        },
        command_intent: podbot::config::CommandIntent::Any,
    };

    match load_config_with_env(&mock_env, &options) {
        Ok(config) => library_boundary_state
            .config_result
            .set(ConfigResult::Ok(Box::new(config))),
        Err(e) => library_boundary_state
            .config_result
            .set(ConfigResult::Err(Arc::new(e))),
    }
}

/// Build the validated API request from the parameters stored by the given
/// step.
fn build_exec_request(library_boundary_state: &LibraryBoundaryState) -> StepResult<ExecRequest> {
    let params = library_boundary_state
        .exec_parameters
        .get()
        .ok_or_else(|| String::from("exec parameters should be configured"))?;
    ExecRequest::new(params.container, params.command)
        .map_err(|error| format!("failed to build exec request: {error}"))
        .map(|request| request.with_mode(params.mode).with_tty(params.tty))
}

/// Match the daemon create-exec options produced for the attached scenario.
fn matches_attached_create_exec(
    container_id: &str,
    options: &bollard::exec::CreateExecOptions<String>,
) -> bool {
    container_id == "lib-sandbox"
        && options.cmd == Some(vec![String::from("echo"), String::from("hello")])
        && options.tty == Some(false)
        && options.attach_stdin == Some(true)
        && options.attach_stdout == Some(true)
        && options.attach_stderr == Some(true)
}

/// Build the mock client configured for `occurrences` executions.
fn build_exec_client(should_fail: bool, occurrences: usize) -> MockLibExecClient {
    let mut client = MockLibExecClient::new();

    if should_fail {
        client
            .expect_create_exec()
            .times(occurrences)
            .withf(matches_attached_create_exec)
            .returning(|_, _| {
                Box::pin(async {
                    Err(bollard::errors::Error::DockerResponseServerError {
                        status_code: 500,
                        message: String::from("create exec failed"),
                    })
                })
            });
        return client;
    }

    client
        .expect_create_exec()
        .times(occurrences)
        .withf(matches_attached_create_exec)
        .returning(|_, _| {
            Box::pin(async {
                Ok(bollard::exec::CreateExecResults {
                    id: String::from("lib-exec-id"),
                })
            })
        });

    client
        .expect_start_exec()
        .times(occurrences)
        .withf(|exec_id, options| {
            exec_id == "lib-exec-id"
                && options.as_ref().is_some_and(|start_options| {
                    !start_options.detach
                        && !start_options.tty
                        && start_options.output_capacity.is_none()
                })
        })
        .returning(|_, _| {
            let output_stream = stream::iter(vec![Ok(LogOutput::StdOut {
                message: Vec::from(&b"lib output"[..]).into(),
            })]);
            Box::pin(async move {
                Ok(bollard::exec::StartExecResults::Attached {
                    output: Box::pin(output_stream),
                    input: Box::pin(tokio::io::sink()),
                })
            })
        });

    client
        .expect_resize_exec()
        .times(0)
        .returning(|_, _| Box::pin(async { Ok(()) }));

    client
        .expect_inspect_exec()
        .times(occurrences)
        .withf(|exec_id| exec_id == "lib-exec-id")
        .returning(|_| {
            let inspect = bollard::models::ExecInspectResponse {
                running: Some(false),
                exit_code: Some(0),
                ..bollard::models::ExecInspectResponse::default()
            };
            Box::pin(async move { Ok(inspect) })
        });

    client
}

/// Convert an exec result into the scenario-state representation.
fn library_result_from_exec(result: podbot::error::Result<CommandOutcome>) -> LibraryResult {
    match result {
        Ok(outcome) => LibraryResult::Ok(outcome),
        Err(error) => LibraryResult::Err(Arc::new(error)),
    }
}

/// Run `occurrences` executions through one injected `ExecContext` and
/// collect their scenario-state results.
fn run_exec_calls(
    library_boundary_state: &LibraryBoundaryState,
    occurrences: usize,
) -> StepResult<Vec<LibraryResult>> {
    let should_fail = library_boundary_state
        .create_exec_should_fail
        .get()
        .unwrap_or(false);
    let request = build_exec_request(library_boundary_state)?;
    let client = build_exec_client(should_fail, occurrences);
    let runtime =
        tokio::runtime::Runtime::new().map_err(|e| format!("failed to create runtime: {e}"))?;
    // Injected contexts use the empty host-stdin reader, so attached scenarios
    // never consume or block on the runner's stdin.
    let context = ExecContext::with_client_for_tests(client, runtime.handle());

    Ok((0..occurrences)
        .map(|_| library_result_from_exec(context.exec(&request)))
        .collect())
}

#[when("the library exec function is called")]
fn when_exec_called(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let results = run_exec_calls(library_boundary_state, 1)?;
    let result = results
        .into_iter()
        .next()
        .ok_or_else(|| String::from("exec call should produce a result"))?;
    library_boundary_state.exec_result.set(result);
    Ok(())
}

#[when("the library exec function is called twice on one context")]
fn when_exec_called_twice(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let results = run_exec_calls(library_boundary_state, 2)?;
    library_boundary_state.repeated_exec_results.set(results);
    Ok(())
}

#[when("each stub orchestration function is called")]
#[cfg(feature = "experimental")]
fn when_stubs_called(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let config = AppConfig::default();
    let request = library_boundary_state
        .run_request
        .get()
        .ok_or_else(|| String::from("run request should be configured"))?;
    let mut results = Vec::new();

    match run_agent(&config, &request) {
        Ok(outcome) => results.push(LibraryResult::Ok(outcome)),
        Err(e) => results.push(LibraryResult::Err(Arc::new(e))),
    }
    match list_containers() {
        Ok(outcome) => results.push(LibraryResult::Ok(outcome)),
        Err(e) => results.push(LibraryResult::Err(Arc::new(e))),
    }
    match stop_container("test-ctr") {
        Ok(outcome) => results.push(LibraryResult::Ok(outcome)),
        Err(e) => results.push(LibraryResult::Err(Arc::new(e))),
    }
    match run_token_daemon("test-ctr") {
        Ok(outcome) => results.push(LibraryResult::Ok(outcome)),
        Err(e) => results.push(LibraryResult::Err(Arc::new(e))),
    }

    library_boundary_state
        .stub_outcomes
        .set(StubOutcomes { results });
    Ok(())
}
