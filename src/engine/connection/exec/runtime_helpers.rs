//! Blocking runtime helpers for synchronous exec wrappers.

use tokio::runtime::RuntimeFlavor;

use crate::error::{ContainerError, PodbotError};

/// Run a fallible exec future synchronously without nesting a Tokio runtime.
/// For example, a current-thread caller uses a scoped thread with its own
/// runtime.
///
/// The path is chosen from both the supplied handle's flavour and the
/// caller's context:
///
/// - Outside any runtime, `runtime.block_on` drives the supplied handle
///   directly, whatever its flavour.
/// - Inside a multi-thread runtime with a multi-thread handle, the call uses
///   `block_in_place` and blocks on the supplied handle.
/// - Every other case (a current-thread handle, or a current-thread caller)
///   polls the future on a fresh runtime owned by a scoped thread. A
///   current-thread handle cannot be driven from a foreign thread, and
///   `block_in_place` panics inside a current-thread runtime.
///
/// The fresh-runtime path is safe only for a self-contained future: one that
/// does not await a task another thread has already spawned onto the supplied
/// runtime, because polling it elsewhere does not drive that runtime. Callers
/// with such a future must invoke the blocking wrapper from the thread that
/// owns the runtime instead.
pub(crate) fn block_on_runtime<F, T>(
    runtime: &tokio::runtime::Handle,
    future: F,
) -> Result<T, PodbotError>
where
    F: std::future::Future<Output = Result<T, PodbotError>> + Send,
    T: Send,
{
    let Ok(caller) = tokio::runtime::Handle::try_current() else {
        return runtime.block_on(future);
    };

    if caller.runtime_flavor() == RuntimeFlavor::MultiThread
        && runtime.runtime_flavor() == RuntimeFlavor::MultiThread
    {
        return tokio::task::block_in_place(|| runtime.block_on(future));
    }

    block_on_fresh_runtime(future)
}

/// Poll `future` to completion on a runtime this call owns.
///
/// The work happens on a scoped thread so a caller already inside a runtime
/// does not nest one, and so the borrowed future never outlives the runtime
/// that drives it.
fn block_on_fresh_runtime<F, T>(future: F) -> Result<T, PodbotError>
where
    F: std::future::Future<Output = Result<T, PodbotError>> + Send,
    T: Send,
{
    std::thread::scope(|scope| {
        let blocking_task = scope.spawn(|| -> Result<T, PodbotError> {
            let blocking_runtime = create_blocking_exec_runtime()?;
            let output = blocking_runtime.block_on(future);
            // A cancelled attached session abandons host stdout/stderr writes
            // that Tokio runs on the blocking pool. Ordinary drop waits for
            // that pool to drain, so a full host pipe would keep this call
            // waiting after the session has already returned. Shut down in the
            // background instead; the abandoned write then finishes or is
            // discarded without holding the caller.
            blocking_runtime.shutdown_background();
            output
        });

        match blocking_task.join() {
            Ok(output) => output,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// Build the thread-local runtime used to bridge synchronous exec calls.
/// For example, runtime initialization failure becomes `RuntimeCreationFailed`.
fn create_blocking_exec_runtime() -> Result<tokio::runtime::Runtime, PodbotError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            PodbotError::from(ContainerError::RuntimeCreationFailed {
                message: error.to_string(),
            })
        })
}

/// Construct a typed exec failure with its target container context.
/// For example, `exec_failed("c", "lost stream")` retains both diagnostic
/// values.
pub(super) fn exec_failed(container_id: &str, message: impl Into<String>) -> PodbotError {
    PodbotError::from(ContainerError::ExecFailed {
        container_id: String::from(container_id),
        message: message.into(),
    })
}

#[cfg(test)]
mod tests {
    //! Unit tests for exec runtime helper utilities.

    use std::io;

    use super::*;
    use eyre::{bail, ensure};
    use rstest::{fixture, rstest};

    enum OutsideTokioOutcome {
        Ok,
        Err,
    }

    #[fixture]
    fn current_thread_runtime() -> io::Result<tokio::runtime::Runtime> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    }

    #[test]
    fn exec_failed_produces_container_exec_failed_error() {
        let err = exec_failed("my-container", "something went wrong");
        assert!(
            matches!(
                err,
                crate::error::PodbotError::Container(
                    crate::error::ContainerError::ExecFailed {
                        ref container_id,
                        ref message,
                    }
                ) if container_id == "my-container" && message == "something went wrong"
            ),
            "unexpected error: {err:?}",
        );
    }

    #[test]
    fn exec_failed_accepts_string_owned_message() {
        let msg = String::from("owned message");
        let err = exec_failed("ctr", msg);
        assert!(
            matches!(
                err,
                crate::error::PodbotError::Container(
                    crate::error::ContainerError::ExecFailed { ref message, .. }
                ) if message == "owned message"
            ),
            "unexpected error: {err:?}",
        );
    }

    #[rstest]
    #[case::ok(OutsideTokioOutcome::Ok)]
    #[case::err(OutsideTokioOutcome::Err)]
    fn block_on_runtime_maps_outcomes_outside_tokio(
        current_thread_runtime: io::Result<tokio::runtime::Runtime>,
        #[case] outcome: OutsideTokioOutcome,
    ) -> eyre::Result<()> {
        let rt = current_thread_runtime?;
        let handle = rt.handle().clone();

        match outcome {
            OutsideTokioOutcome::Ok => {
                let result: Result<u32, crate::error::PodbotError> =
                    block_on_runtime(&handle, async { Ok(42_u32) });

                ensure!(result? == 42, "future should resolve to Ok(42)");
            }
            OutsideTokioOutcome::Err => {
                let result: Result<(), crate::error::PodbotError> =
                    block_on_runtime(&handle, async { Err(exec_failed("c", "injected error")) });

                let Err(err) = result else {
                    bail!("future should resolve to Err");
                };
                ensure!(
                    matches!(
                        err,
                        crate::error::PodbotError::Container(
                            crate::error::ContainerError::ExecFailed { ref message, .. }
                        ) if message == "injected error"
                    ),
                    "unexpected error: {err:?}",
                );
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_on_runtime_resolves_future_inside_tokio_context() {
        let handle = tokio::runtime::Handle::current();

        let result: Result<u32, crate::error::PodbotError> =
            block_on_runtime(&handle, async { Ok(99_u32) });

        let resolved_value = result.expect("future should resolve to Ok(99) inside Tokio");
        assert_eq!(resolved_value, 99);
    }

    /// A current-thread handle inside a runtime must not stall on a future
    /// that needs a timer driver, which `Handle::block_on` would not run.
    #[tokio::test(flavor = "current_thread")]
    async fn block_on_runtime_drives_timers_for_a_current_thread_handle() {
        let handle = tokio::runtime::Handle::current();

        let result: Result<u32, crate::error::PodbotError> = block_on_runtime(&handle, async {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            Ok(42_u32)
        });

        assert_eq!(
            result.expect("a timer-driven future should complete"),
            42,
            "the bridge must supply its own timer driver"
        );
    }
}
