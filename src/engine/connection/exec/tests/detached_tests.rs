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
    // The create future is constructed (recording the call) before the race
    // fires; start and inspect are never reached.
    setup_create_exec_simple(&mut client, "exec-1");
    client.expect_start_exec().never();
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

/// Cancellation during a pending exit inspection returns the cancellation
/// error instead of waiting for an inspection that may never complete.
#[rstest]
fn inspect_exit_code_until_cancelled_interrupts_a_pending_inspection(runtime: RuntimeFixture) {
    let rt = runtime.expect("runtime fixture should initialize");
    let cancel = crate::engine::CancelToken::new();
    let trigger = cancel.clone();
    rt.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        trigger.cancel();
    });
    // A future that never resolves proves the race short-circuits on cancel.
    let never = async { std::future::pending::<Result<i64, PodbotError>>().await };

    let result: Result<i64, PodbotError> = rt
        .block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                super::super::exit_inspection::inspect_exit_code_until_cancelled(
                    Some(&cancel),
                    "ctr",
                    never,
                ),
            )
            .await
        })
        .expect("cancellation must release the inspection");

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::ExecFailed { .. }))
        ),
        "cancellation must fail the inspection, got {result:?}"
    );
}
