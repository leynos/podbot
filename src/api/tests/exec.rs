//! Exec request and client-adapter tests for the API module.
//!
//! This submodule keeps exec-specific request validation, deserialization, and
//! client dispatch fixtures out of the broader API test module. The tests stay
//! close to the API boundary while sharing a focused mock client for the engine
//! port.

use bollard::container::LogOutput;
use bollard::exec::StartExecOptions;
use futures_util::stream;
use mockall::mock;
use rstest::{fixture, rstest};

use super::super::exec::exec_with_client;
use super::super::{CommandOutcome, ExecContext, ExecMode, ExecRequest};
use crate::engine::{
    ContainerExecClient, CreateExecFuture, ExecMode as EngineExecMode, InspectExecFuture,
    ResizeExecFuture, StartExecFuture,
};
use crate::error::{ConfigError, PodbotError};

mock! {
    #[derive(Debug)]
    ApiExecClient {}

    impl ContainerExecClient for ApiExecClient {
        fn create_exec(&self, container_id: &str, options: bollard::exec::CreateExecOptions<String>) -> CreateExecFuture<'_>;
        fn start_exec(&self, exec_id: &str, options: Option<bollard::exec::StartExecOptions>) -> StartExecFuture<'_>;
        fn inspect_exec(&self, exec_id: &str) -> InspectExecFuture<'_>;
        fn resize_exec(&self, exec_id: &str, options: bollard::exec::ResizeExecOptions) -> ResizeExecFuture<'_>;
    }
}

struct InvalidExecCase {
    container: &'static str,
    command: Vec<String>,
    expected_field: &'static str,
}

type InvalidExecCaseBuilder = fn(&'static str, Vec<String>, &'static str) -> InvalidExecCase;

#[fixture]
fn invalid_exec_case() -> InvalidExecCaseBuilder {
    |container, command, expected_field| InvalidExecCase {
        container,
        command,
        expected_field,
    }
}

#[rstest]
fn exec_request_defaults_to_attached_without_tty() {
    let request =
        ExecRequest::new("sandbox", vec![String::from("echo")]).expect("request should be valid");

    assert_eq!(request.mode(), ExecMode::Attached);
    assert!(!request.tty());
}

#[rstest]
#[case(ExecMode::Attached, EngineExecMode::Attached)]
#[case(ExecMode::Detached, EngineExecMode::Detached)]
#[case(ExecMode::Protocol, EngineExecMode::Protocol)]
fn exec_mode_maps_to_engine_mode(
    #[case] api_mode: ExecMode,
    #[case] expected_engine_mode: EngineExecMode,
) {
    let engine_mode: EngineExecMode = api_mode.into();
    assert_eq!(engine_mode, expected_engine_mode);
}

#[rstest]
fn exec_request_builder_methods_preserve_other_fields() {
    let base = ExecRequest::new("sandbox", vec![String::from("echo"), String::from("hello")])
        .expect("request should be valid");

    let updated = base.clone().with_mode(ExecMode::Protocol).with_tty(true);

    assert_eq!(updated.container(), "sandbox");
    assert_eq!(
        updated.command(),
        &[String::from("echo"), String::from("hello")]
    );
    assert_eq!(updated.mode(), ExecMode::Protocol);
    assert!(!updated.tty());

    assert_eq!(base.container(), "sandbox");
    assert_eq!(
        base.command(),
        &[String::from("echo"), String::from("hello")]
    );
    assert_eq!(base.mode(), ExecMode::Attached);
    assert!(!base.tty());
}

#[rstest]
#[case(ExecMode::Detached)]
#[case(ExecMode::Protocol)]
fn exec_request_normalizes_tty_for_non_attached_modes(#[case] mode: ExecMode) {
    let request = ExecRequest::new("sandbox", vec![String::from("echo")])
        .expect("request should be valid")
        .with_tty(true)
        .with_mode(mode)
        .with_tty(true);

    assert_eq!(request.mode(), mode);
    assert!(
        !request.tty(),
        "tty should be disabled for non-attached modes"
    );
}

#[rstest]
#[case("   ", vec![String::from("echo")], "container")]
#[case("sandbox", Vec::new(), "command")]
#[case("sandbox", vec![String::from("  ")], "command[0]")]
fn exec_request_rejects_missing_required_fields(
    #[case] input_container: &'static str,
    #[case] input_command: Vec<String>,
    #[case] expected_field: &'static str,
    #[from(invalid_exec_case)] build_invalid_exec_case: InvalidExecCaseBuilder,
) {
    let invalid_exec_case = build_invalid_exec_case(input_container, input_command, expected_field);
    let error = ExecRequest::new(invalid_exec_case.container, invalid_exec_case.command)
        .expect_err("invalid exec request should be rejected");

    assert!(matches!(
        error,
        PodbotError::Config(ConfigError::MissingRequired { field })
            if field == invalid_exec_case.expected_field
    ));
}

#[rstest]
#[case::zero_exit_code(0, CommandOutcome::Success)]
#[case::non_zero_exit_code(42, CommandOutcome::CommandExit { code: 42 })]
fn exec_with_client_maps_exit_code_to_outcome(
    #[case] exit_code: i64,
    #[case] expected: CommandOutcome,
) {
    let outcome = run_exec_entry_point(ExecEntryPoint::Client, ExecMode::Detached, exit_code);
    assert_eq!(outcome, expected);
}

#[rstest]
#[case::attached_success(ExecMode::Attached, 0, CommandOutcome::Success)]
#[case::attached_non_zero(ExecMode::Attached, 7, CommandOutcome::CommandExit { code: 7 })]
#[case::detached_success(ExecMode::Detached, 0, CommandOutcome::Success)]
#[case::detached_non_zero(ExecMode::Detached, 42, CommandOutcome::CommandExit { code: 42 })]
fn exec_context_exec_maps_exit_code_to_outcome(
    #[case] mode: ExecMode,
    #[case] exit_code: i64,
    #[case] expected: CommandOutcome,
) {
    let outcome = run_exec_entry_point(ExecEntryPoint::Context, mode, exit_code);
    assert_eq!(outcome, expected);
}

#[rstest]
fn exec_context_reuses_injected_client_across_executions() {
    let (request, runtime, client) = exec_fixture(ExecMode::Attached, 0, 2);
    let context = ExecContext::with_client_for_tests(client, runtime.handle());

    let first = context.exec(&request).expect("first exec should succeed");
    let second = context.exec(&request).expect("second exec should succeed");

    assert_eq!(first, CommandOutcome::Success);
    assert_eq!(second, CommandOutcome::Success);
}

#[rstest]
fn exec_context_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ExecContext>();
}

#[rstest]
#[case(r#"{"container":"   ","command":["echo"]}"#, "container")]
#[case(r#"{"container":"sandbox","command":[]}"#, "command")]
#[case(r#"{"container":"sandbox","command":["   "]}"#, "command[0]")]
fn exec_request_deserialization_reuses_validation(
    #[case] payload: &str,
    #[case] expected_field: &str,
) {
    let error = serde_json::from_str::<ExecRequest>(payload)
        .expect_err("invalid payload should fail validation");

    assert!(
        error.to_string().contains(expected_field),
        "expected error to mention {expected_field}, got: {error}"
    );
}

#[rstest]
#[case(
    r#"{"container":"sandbox","command":["echo"],"mode":"Detached","tty":true}"#,
    ExecMode::Detached
)]
#[case(
    r#"{"container":"sandbox","command":["echo"],"mode":"Protocol","tty":true}"#,
    ExecMode::Protocol
)]
fn exec_request_deserialization_normalizes_tty_for_non_attached_modes(
    #[case] payload: &str,
    #[case] expected_mode: ExecMode,
) {
    let request = serde_json::from_str::<ExecRequest>(payload).expect("payload should deserialize");

    assert_eq!(request.mode(), expected_mode);
    assert!(
        !request.tty(),
        "tty should be disabled for non-attached modes"
    );
}

/// Entry point exercised by the exit-code mapping tests.
#[derive(Clone, Copy, Debug)]
enum ExecEntryPoint {
    Client,
    Context,
}

/// Build a request, runtime, and configured mock for one exec scenario.
fn exec_fixture(
    mode: ExecMode,
    exit_code: i64,
    expected_calls: usize,
) -> (ExecRequest, tokio::runtime::Runtime, MockApiExecClient) {
    let request = ExecRequest::new("sandbox", vec![String::from("echo"), String::from("ok")])
        .expect("request should be valid")
        .with_mode(mode)
        .with_tty(false);
    let runtime = tokio::runtime::Runtime::new().expect("runtime should be created");
    let mut client = MockApiExecClient::new();
    configure_exec_client(&mut client, mode, exit_code, expected_calls);
    (request, runtime, client)
}

/// Run one request through the chosen entry point and unwrap the outcome.
fn run_exec_entry_point(
    entry_point: ExecEntryPoint,
    mode: ExecMode,
    exit_code: i64,
) -> CommandOutcome {
    let (request, runtime, client) = exec_fixture(mode, exit_code, 1);
    let result = match entry_point {
        ExecEntryPoint::Client => exec_with_client(&client, runtime.handle(), &request),
        ExecEntryPoint::Context => {
            ExecContext::with_client_for_tests(client, runtime.handle()).exec(&request)
        }
    };
    result.expect("exit code should map to a command outcome")
}

/// Configure create/start/resize/inspect expectations for an exec run.
///
/// The matchers pin the translated request options and exec id so a wiring
/// regression fails the mock rather than passing through silently.
fn configure_exec_client(
    client: &mut MockApiExecClient,
    mode: ExecMode,
    exit_code: i64,
    expected_calls: usize,
) {
    let attached = matches!(mode, ExecMode::Attached);
    expect_create_exec(client, attached, expected_calls);
    expect_start_exec(client, attached, expected_calls);
    expect_resize_exec(client, attached);
    expect_inspect_exec(client, exit_code, expected_calls);
}

fn expect_create_exec(client: &mut MockApiExecClient, attached: bool, expected_calls: usize) {
    client
        .expect_create_exec()
        .times(expected_calls)
        .withf(move |container_id, options| {
            container_id == "sandbox"
                && options.cmd == Some(vec![String::from("echo"), String::from("ok")])
                && options.tty == Some(false)
                && options.attach_stdin == Some(attached)
                && options.attach_stdout == Some(attached)
                && options.attach_stderr == Some(attached)
        })
        .returning(|_, _| {
            Box::pin(async {
                Ok(bollard::exec::CreateExecResults {
                    id: String::from("api-exec-id"),
                })
            })
        });
}

fn expect_start_exec(client: &mut MockApiExecClient, attached: bool, expected_calls: usize) {
    let expected_start = StartExecOptions {
        detach: !attached,
        tty: false,
        output_capacity: None,
    };
    client
        .expect_start_exec()
        .times(expected_calls)
        .withf(move |exec_id, options| exec_id == "api-exec-id" && *options == Some(expected_start))
        .returning(move |_, _| {
            Box::pin(async move {
                Ok(if attached {
                    attached_start_result()
                } else {
                    bollard::exec::StartExecResults::Detached
                })
            })
        });
}

fn attached_start_result() -> bollard::exec::StartExecResults {
    let output_stream = stream::iter(vec![Ok(LogOutput::StdOut {
        message: Vec::from(&b"api output"[..]).into(),
    })]);
    bollard::exec::StartExecResults::Attached {
        output: Box::pin(output_stream),
        input: Box::pin(tokio::io::sink()),
    }
}

fn expect_resize_exec(client: &mut MockApiExecClient, attached: bool) {
    if attached {
        client
            .expect_resize_exec()
            .times(0..)
            .returning(|_, _| Box::pin(async { Ok(()) }));
    } else {
        client.expect_resize_exec().never();
    }
}

fn expect_inspect_exec(client: &mut MockApiExecClient, exit_code: i64, expected_calls: usize) {
    client
        .expect_inspect_exec()
        .times(expected_calls)
        .withf(|exec_id| exec_id == "api-exec-id")
        .returning(move |_| {
            let inspect = bollard::models::ExecInspectResponse {
                running: Some(false),
                exit_code: Some(exit_code),
                ..bollard::models::ExecInspectResponse::default()
            };
            Box::pin(async move { Ok(inspect) })
        });
}
