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

/// Stop and remove the container, tolerating an already-absent container.
pub(super) fn teardown<L: ContainerLifecycleClient + Sync>(
    runtime: &tokio::runtime::Handle,
    lifecycle: &L,
    container_id: &str,
) -> PodbotResult<()> {
    let stop_error =
        EngineConnector::stop_container(runtime, lifecycle, container_id, TEARDOWN_GRACE_SECONDS)
            .err()
            .filter(|error| !is_not_found(error));
    let remove_error = EngineConnector::remove_container(runtime, lifecycle, container_id)
        .err()
        .filter(|error| !is_not_found(error));

    match (stop_error, remove_error) {
        (Some(error), _) | (None, Some(error)) => Err(error),
        (None, None) => Ok(()),
    }
}

/// Return whether an error means the container no longer exists.
const fn is_not_found(error: &PodbotError) -> bool {
    matches!(
        error,
        PodbotError::Container(ContainerError::NotFound { .. })
    )
}
