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

/// A cancelled `exec_with_cancel` returns an `ExecFailed` cancellation error
/// without polling exit inspection, so a still-running sandbox cannot hold the
/// caller.
#[rstest]
fn exec_with_cancel_reports_cancellation_before_inspection(runtime: RuntimeFixture) {
    let rt = runtime.expect("runtime fixture should initialize");
    let runtime_handle = rt.handle().clone();
    let mut client = MockExecClient::new();
    setup_create_exec_simple(&mut client, "exec-1");
    setup_start_exec_detached(&mut client);
    // Exit inspection must not run once the token is cancelled.
    client.expect_inspect_exec().never();
    let request = make_detached_exec_request("sandbox-123", vec![String::from("true")])
        .expect("detached exec request should build");
    let cancel = crate::engine::CancelToken::new();
    cancel.cancel();

    let result = EngineConnector::exec_with_cancel(&runtime_handle, &client, &request, cancel);

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::ExecFailed { .. }))
        ),
        "a cancelled exec must fail closed, got {result:?}"
    );
}
