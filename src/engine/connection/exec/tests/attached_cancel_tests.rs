//! Attached-session cancellation tests.
//!
//! An attached session can outlive its container when recovery also fails, so
//! every await before and inside the output loop must observe the caller's
//! cancellation token. This case drives the real entry point rather than the
//! race helper, so a regression that drops the token from the initial resize
//! shows up as a hang that the test's own timeout catches.

use futures_util::Stream;
use std::pin::Pin;

use super::*;

/// A stalled initial terminal resize is released by cancellation.
///
/// The resize runs before the output loop starts, so if it ignored the token a
/// caller whose sandbox could not be stopped or removed would wait forever.
/// The resize future here never resolves; only cancellation can end the call.
#[cfg(unix)]
#[rstest]
fn a_pending_initial_resize_is_released_by_cancellation(runtime: RuntimeFixture) {
    let rt = runtime.expect("runtime fixture should initialize");
    let mut client = MockExecClient::new();
    client
        .expect_resize_exec()
        .times(1)
        .returning(|_, _| Box::pin(std::future::pending()));
    let request =
        make_attached_exec_request("sandbox-123", true).expect("attached request should build");
    let size_provider = make_terminal_size_provider(120, 42);
    let cancel = crate::engine::CancelToken::new();
    let trigger = cancel.clone();
    rt.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        trigger.cancel();
    });
    let output: Pin<
        Box<
            dyn Stream<Item = Result<bollard::container::LogOutput, bollard::errors::Error>> + Send,
        >,
    > = Box::pin(futures_util::stream::empty());
    let input: Pin<Box<dyn tokio::io::AsyncWrite + Send>> = Box::pin(tokio::io::sink());

    let result = rt.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            super::super::attached::run_attached_session_async(
                &client,
                &request,
                "exec-1",
                output,
                input,
                &size_provider,
                true,
                Some(cancel),
            ),
        )
        .await
        .expect("cancellation must release a pending initial resize")
    });

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::ExecFailed { .. }))
        ),
        "a cancelled initial resize must fail closed, got {result:?}"
    );
}
