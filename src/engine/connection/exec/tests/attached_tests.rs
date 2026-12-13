//! Attached-session exec lifecycle tests.

use super::*;

fn assert_attached_success_exit_code(result: &ExecResult) {
    assert_eq!(result.exit_code(), 0);
}

struct AttachedResizeCase {
    tty: bool,
    exec_id: &'static str,
    terminal_size: TerminalSize,
    output_messages: Vec<&'static [u8]>,
    should_resize: bool,
}

#[rstest]
#[case(AttachedResizeCase {
    tty: true,
    exec_id: "exec-4",
    terminal_size: TerminalSize {
        width: 120,
        height: 42,
    },
    output_messages: vec![&b"ok"[..]],
    should_resize: true,
})]
#[case(AttachedResizeCase {
    tty: false,
    exec_id: "exec-5",
    terminal_size: TerminalSize {
        width: 80,
        height: 24,
    },
    output_messages: vec![],
    should_resize: false,
})]
fn exec_async_attached_resize_behaviour(runtime: RuntimeFixture, #[case] case: AttachedResizeCase) {
    let runtime_handle = runtime.expect("runtime fixture should initialize");
    let mut client = MockExecClient::new();
    setup_create_exec_expectation(&mut client, case.exec_id, case.tty);
    setup_start_exec_attached(&mut client, case.tty, case.output_messages);
    setup_attached_resize_expectation_for_case(
        &mut client,
        case.exec_id,
        case.terminal_size,
        case.should_resize,
    );
    setup_inspect_exec_once(&mut client, Some(0));

    let request = make_attached_exec_request("sandbox-123", case.tty)
        .expect("attached exec request should build");
    let terminal_size_provider = StubTerminalSizeProvider {
        terminal_size: Some(case.terminal_size),
    };
    let result =
        execute_and_assert_success(&runtime_handle, &client, &request, &terminal_size_provider)
            .expect("attached exec should succeed");
    assert_attached_success_exit_code(&result);
}

/// A non-TTY attached session skips resize and logs why, so the CLI can
/// explain the skipped detection without consulting the size provider.
///
/// `#[traced_test]` captures the event through the process-global subscriber
/// installed for this test's span.
#[rstest]
#[tracing_test::traced_test]
fn exec_async_attached_logs_skipped_resize_without_tty(runtime: RuntimeFixture) {
    let runtime_handle = runtime.expect("runtime fixture should initialize");
    let mut client = MockExecClient::new();
    setup_create_exec_expectation(&mut client, "exec-7", false);
    setup_start_exec_attached(&mut client, false, vec![]);
    client.expect_resize_exec().never();
    setup_inspect_exec_once(&mut client, Some(0));

    let request = make_attached_exec_request("sandbox-log", false)
        .expect("attached exec request should build");
    let terminal_size_provider = make_terminal_size_provider(120, 42);

    execute_and_assert_success(&runtime_handle, &client, &request, &terminal_size_provider)
        .expect("attached exec should succeed");

    assert!(
        logs_contain("terminal size detection skipped because the exec request has no tty"),
        "non-TTY resize skip should be logged"
    );
    assert!(
        logs_contain("sandbox-log"),
        "resize skip should include the container id"
    );
}

#[rstest]
fn exec_async_attached_propagates_resize_failures(runtime: RuntimeFixture) {
    let runtime_handle = runtime.expect("runtime fixture should initialize");
    let mut client = MockExecClient::new();
    setup_create_exec_expectation(&mut client, "exec-6", true);
    setup_start_exec_attached(&mut client, true, vec![]);
    setup_resize_exec_failure(&mut client, bollard::errors::Error::RequestTimeoutError);
    client.expect_inspect_exec().never();

    let request = make_attached_exec_request("sandbox-123", true)
        .expect("attached exec request should build");
    let terminal_size_provider = make_terminal_size_provider(120, 42);

    let result = runtime_handle.block_on(EngineConnector::exec_async_with_terminal_size_provider(
        &client,
        &request,
        &terminal_size_provider,
    ));
    assert_exec_failed!(
        result,
        "resize exec failed",
        "expected resize failure mapping"
    );
}
