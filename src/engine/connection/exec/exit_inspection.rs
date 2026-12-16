//! Cancellation-aware exit inspection for exec sessions.
//!
//! Split from `exec` so the module stays within the line limit, and so the
//! race between inspecting for an exit code and a caller's cancellation lives
//! beside the code that needs it.

use super::cancel::CancelToken;
use super::exec_failed;
use crate::error::PodbotError;

/// Await `future`, returning a cancellation error if `cancel` fires first.
///
/// Any await in the exec path that could stall — creating the session,
/// starting it, or polling for its exit — goes through this so a cancellation
/// releases it regardless of whether the sandbox can be stopped or removed.
///
/// # Errors
///
/// Returns `ContainerError::ExecFailed` when `cancel` fires before `future`
/// completes; otherwise `future`'s own result is returned unchanged.
pub(super) async fn race_cancel<F, T>(
    cancel: Option<&CancelToken>,
    container_id: &str,
    action: &str,
    future: F,
) -> Result<T, PodbotError>
where
    F: std::future::Future<Output = T>,
{
    let Some(token) = cancel else {
        return Ok(future.await);
    };
    tokio::select! {
        biased;
        () = token.cancelled() => Err(exec_failed(
            container_id,
            format!("exec session was cancelled during {action}"),
        )),
        value = future => Ok(value),
    }
}

/// Await exit inspection, returning a cancellation error if `cancel` fires first.
///
/// The output stream can close before the token is cancelled (for example when
/// a forced removal closes it while the sandbox otherwise stays up). In that
/// window `wait_for_exit_code_async` polls inspect and never observes the
/// token, so race the whole inspection against cancellation — this also covers
/// a cancellation that arrives after inspection has started.
pub(super) async fn inspect_exit_code_until_cancelled<F>(
    cancel: Option<&CancelToken>,
    container_id: &str,
    inspection: F,
) -> Result<i64, PodbotError>
where
    F: std::future::Future<Output = Result<i64, PodbotError>>,
{
    let Some(token) = cancel else {
        return inspection.await;
    };
    tokio::select! {
        biased;
        () = token.cancelled() => Err(exec_failed(
            container_id,
            "exec session was cancelled before exit inspection completed",
        )),
        exit_code = inspection => exit_code,
    }
}
