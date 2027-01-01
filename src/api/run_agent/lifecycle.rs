//! Container verification and teardown for the agent lifecycle.
//!
//! These steps bracket the agent session: the token mount is confirmed before
//! the agent starts, and the sandbox is stopped and removed on every path. They
//! are kept apart from the orchestration module so each file describes one
//! stage of the run.

use crate::engine::{ContainerLifecycleClient, EngineConnector};
use crate::error::{ConfigError, ContainerError, PodbotError, Result as PodbotResult};

use super::request::RunPlan;

/// Grace period before the engine kills a container during teardown.
pub(super) const TEARDOWN_GRACE_SECONDS: i32 = 10;

/// Confirm the container mounts the token directory the daemon writes.
///
/// A store the container never mounted is silently useless, so the live mounts
/// are checked before the agent runs without refresh.
pub(super) fn verify_token_mount<L: ContainerLifecycleClient + Sync>(
    runtime: &tokio::runtime::Handle,
    lifecycle: &L,
    plan: &RunPlan,
    container_id: &str,
) -> PodbotResult<()> {
    if plan.token_store.is_none() {
        return Ok(());
    }
    let inspected = EngineConnector::inspect_container(runtime, lifecycle, container_id)?;
    let mounted = inspected
        .mounts
        .unwrap_or_default()
        .iter()
        .filter_map(|mount| mount.destination.as_deref())
        .any(|destination| destination == crate::github::CONTAINER_TOKEN_DIR);
    if mounted {
        return Ok(());
    }
    Err(ConfigError::MissingRequired {
        field: String::from("container.token_mount"),
    }
    .into())
}

/// Upper bound for each teardown call.
///
/// The graceful stop already waits out the engine's grace period, so a call
/// that outlives this bound is not a slow stop but an engine the caller must
/// not wait on. A timed-out call is dropped, releasing the request.
const TEARDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Stop and remove the container, tolerating an already-absent container.
///
/// Both calls run on the private current-thread runtime that
/// [`bounded_teardown`] builds, under [`TEARDOWN_TIMEOUT`], so a stalled engine
/// cannot hold the caller after a daemon failure. No caller-owned runtime
/// handle is involved.
pub(super) fn teardown<L: ContainerLifecycleClient + Sync>(
    lifecycle: &L,
    container_id: &str,
) -> PodbotResult<()> {
    let stop_error = bounded_teardown(
        container_id,
        stop_timed_out,
        EngineConnector::stop_container_async(lifecycle, container_id, TEARDOWN_GRACE_SECONDS),
    )
    .err()
    .filter(|error| !is_not_found(error));
    let remove_error = bounded_teardown(
        container_id,
        remove_timed_out,
        EngineConnector::remove_container_async(lifecycle, container_id),
    )
    .err()
    .filter(|error| !is_not_found(error));

    match (stop_error, remove_error) {
        (Some(error), _) | (None, Some(error)) => Err(error),
        (None, None) => Ok(()),
    }
}

/// Run one teardown call under [`TEARDOWN_TIMEOUT`] on a private runtime.
///
/// The daemon and recovery paths already own runtimes; teardown may be called
/// after them, so it drives its own current-thread runtime and drops a call
/// that overruns the bound.
fn bounded_teardown<F, T>(
    container_id: &str,
    on_timeout: fn(String, String) -> PodbotError,
    future: F,
) -> PodbotResult<T>
where
    F: std::future::Future<Output = PodbotResult<T>>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| ConfigError::InvalidValue {
            field: String::from("container.teardown_runtime"),
            reason: error.to_string(),
        })?;
    let message = format!("the engine did not answer within {TEARDOWN_TIMEOUT:?}");
    runtime.block_on(async {
        tokio::time::timeout(TEARDOWN_TIMEOUT, future)
            .await
            .unwrap_or_else(|_| Err(on_timeout(String::from(container_id), message)))
    })
}

/// Build the typed failure for a stop that outran its bound.
const fn stop_timed_out(container_id: String, message: String) -> PodbotError {
    PodbotError::Container(ContainerError::StopFailed {
        container_id,
        message,
    })
}

/// Build the typed failure for a removal that outran its bound.
const fn remove_timed_out(container_id: String, message: String) -> PodbotError {
    PodbotError::Container(ContainerError::RemoveFailed {
        container_id,
        message,
    })
}

/// Return whether an error means the container no longer exists.
const fn is_not_found(error: &PodbotError) -> bool {
    matches!(
        error,
        PodbotError::Container(ContainerError::NotFound { .. })
    )
}
