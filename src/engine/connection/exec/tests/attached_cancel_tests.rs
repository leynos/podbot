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
    // Signalled from inside the mock, so cancellation cannot win the race
    // before the session has actually reached the resize. A timer alone would
    // let a delayed poll cancel first, skip the resize, and fail `.times(1)`
    // even though cancellation behaved correctly.
    let resize_reached = std::sync::Arc::new(tokio::sync::Notify::new());
    let reached = std::sync::Arc::clone(&resize_reached);
    let mut client = MockExecClient::new();
    client.expect_resize_exec().times(1).returning(move |_, _| {
        reached.notify_one();
        Box::pin(std::future::pending())
    });
    let request =
        make_attached_exec_request("sandbox-123", true).expect("attached request should build");
    let size_provider = make_terminal_size_provider(120, 42);
    let cancel = crate::engine::CancelToken::new();
    let trigger = cancel.clone();
    rt.spawn(async move {
        resize_reached.notified().await;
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

/// A host stream that accepts nothing, modelling a full pipe or a reader that
/// never reads.
struct BlockedWriter;

impl tokio::io::AsyncWrite for BlockedWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Pending
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

/// A chunk write to a blocked host stream is released by cancellation.
///
/// Writing the daemon's output is a separate await from waiting for the stream
/// itself, so it needs the token too: without it a caller whose sandbox could
/// not be stopped or removed would wait for a host reader that never drains.
#[rstest]
fn a_blocked_host_write_is_released_by_cancellation() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let cancel = crate::engine::CancelToken::new();
    let trigger = cancel.clone();
    runtime.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        trigger.cancel();
    });
    let chunk = Some(Ok(bollard::container::LogOutput::StdOut {
        message: Vec::from(b"hello".as_slice()).into(),
    }));

    let outcome = runtime.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            super::super::output_chunk::write_exec_output_chunk(
                "ctr",
                chunk,
                super::super::output_chunk::HostStreams {
                    stdout: &mut BlockedWriter,
                    stderr: &mut BlockedWriter,
                },
                Some(&cancel),
            ),
        )
        .await
        .expect("cancellation must release a blocked host write")
    });

    assert_eq!(
        outcome.expect("a cancelled write is a clean stop, not an error"),
        super::super::output_chunk::ChunkWrite::Cancelled,
        "the write must report cancellation rather than block"
    );
}
