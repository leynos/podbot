//! Token-store cleanup policy for the standalone daemon.
//!
//! The store is removed only once its container has gone: while the container
//! exists, the running session owns the mounted token file and removing the
//! directory underneath it would break refresh. This module decides that
//! condition and bounds the closing inspection so a stalled engine cannot keep
//! the daemon's caller waiting.

use crate::engine::{ContainerLifecycleClient, EngineConnector};
use crate::error::{ContainerError, PodbotError, Result as PodbotResult};
use crate::github::TokenStore;

use super::presence::{self, Presence};
use super::target::DaemonTarget;

/// The store under decision plus the poller's final observation.
///
/// Grouping them keeps [`cleanup_if_session_ended`] within the project's
/// argument limit without implying the two travel independently.
pub(super) struct CleanupScope<'a> {
    /// Host store that may need removing.
    pub(super) store: &'a TokenStore,
    /// Last presence the poller observed.
    pub(super) last_seen: Presence,
}

/// Remove the store only once its container has gone.
///
/// While the container exists, the running session owns the mounted token
/// file. Once the container has been removed the store is debris, and the
/// daemon that discovers this is the right place to clean it up.
///
/// `scope.last_seen` is the poller's final observation. An explicit removal
/// there is trusted even if this closing inspection then fails, so a watcher
/// that saw the container go still cleans up. When removal is unconfirmed the
/// store is retained and the inspection error is returned: reporting success
/// would tell the caller the session ended cleanly while leaving a token file
/// behind with nothing tracking it.
pub(super) fn cleanup_if_session_ended<C: ContainerLifecycleClient + Sync>(
    client: &C,
    runtime: &tokio::runtime::Runtime,
    target: &DaemonTarget,
    scope: &CleanupScope<'_>,
) -> PodbotResult<()> {
    if scope.last_seen == Presence::Gone {
        return scope.store.cleanup();
    }
    match bounded_cleanup_inspection(runtime, client, &target.container) {
        Ok(_) => Ok(()),
        Err(PodbotError::Container(ContainerError::NotFound { .. })) => scope.store.cleanup(),
        Err(error) => {
            tracing::warn!(
                %error,
                container = %target.container,
                "failed to confirm container removal; keeping the token store"
            );
            Err(error)
        }
    }
}

/// Inspect the container under [`presence::INSPECTION_TIMEOUT`].
///
/// The closing check runs after the refresh loop has stopped, so a stalled
/// engine would otherwise keep the daemon's caller waiting. A timeout is an
/// unconfirmed removal, which the caller surfaces.
fn bounded_cleanup_inspection<C: ContainerLifecycleClient>(
    runtime: &tokio::runtime::Runtime,
    client: &C,
    container: &str,
) -> PodbotResult<bollard::models::ContainerInspectResponse> {
    // The timeout future must be built inside the runtime so `tokio::time`
    // has a reactor to register with.
    runtime
        .block_on(async {
            tokio::time::timeout(
                presence::INSPECTION_TIMEOUT,
                EngineConnector::inspect_container_async(client, container),
            )
            .await
        })
        .unwrap_or_else(|_| {
            // The bound is a fixed constant, so this is an engine failure the
            // caller can match on, not a configuration complaint.
            Err(ContainerError::InspectFailed {
                container_id: String::from(container),
                message: format!(
                    "the engine did not answer within {:?}",
                    presence::INSPECTION_TIMEOUT
                ),
            }
            .into())
        })
}
