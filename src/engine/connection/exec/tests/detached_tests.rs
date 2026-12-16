//! Detached-session exec lifecycle tests.

use super::*;

#[rstest]
fn exec_async_detached_returns_exit_code(runtime: RuntimeFixture) {
    let runtime_handle = runtime.expect("runtime fixture should initialize");
    let mut client = MockExecClient::new();
    setup_create_exec_simple(&mut client, "exec-1");
    setup_start_exec_detached(&mut client);
    lifecycle_helpers::setup_inspect_exec_with_running_transition(&mut client, 7, 1);

    let request = make_detached_exec_request("sandbox-123", vec![String::from("true")])
        .expect("detached exec request should build");
    let expected = DetachedExecExpectation {
        exec_id: "exec-1",
        exit_code: 7,
    };
    let result = execute_detached_and_assert_result(&runtime_handle, &client, &request)
        .expect("detached exec should succeed");
    assert_detached_exec_expectation(&result, expected);
}

/// `exec_with_cancel` runs a detached request to completion even with an
/// already-cancelled token: cancellation only interrupts attachment, so a
/// detached session still reports its exit code.
#[rstest]
fn exec_with_cancel_runs_detached_to_completion(runtime: RuntimeFixture) {
    let rt = runtime.expect("runtime fixture should initialize");
    let runtime_handle = rt.handle().clone();
    let mut client = MockExecClient::new();
    setup_create_exec_simple(&mut client, "exec-1");
    setup_start_exec_detached(&mut client);
    lifecycle_helpers::setup_inspect_exec_with_running_transition(&mut client, 3, 1);
    let request = make_detached_exec_request("sandbox-123", vec![String::from("true")])
        .expect("detached exec request should build");
    let cancel = crate::engine::CancelToken::new();
    cancel.cancel();

    let result = EngineConnector::exec_with_cancel(&runtime_handle, &client, &request, cancel)
        .expect("exec_with_cancel should succeed for a detached request");

    assert_eq!(result.exec_id(), "exec-1");
    assert_eq!(result.exit_code(), 3);
}
