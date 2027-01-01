//! Container-liveness polling for the standalone token daemon.
//!
//! The refresh loop waits on shutdown, its refresh deadline, and the container
//! state in one `select!`. A synchronous inspection inside that future would
//! block every other branch — the engine call runs on the daemon's own runtime
//! — so liveness is sampled on a separate thread that publishes a flag the
//! loop only reads.
//!
//! Only an explicit `NotFound` counts as removal. Any other inspection failure
//! leaves the state unknown, which is not proof that the sandbox has gone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use crate::engine::{ContainerLifecycleClient, EngineConnector};
use crate::error::{ContainerError, PodbotError};

/// How long the poller rests between inspections.
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Upper bound for one inspection.
///
/// The poller's own runtime is joined when the refresh loop finishes, so an
/// inspection that never returns would hold the daemon open. A timed-out
/// inspection is an unknown state, which is treated as still present. The
/// value drops under test so a pending-inspection case does not sleep for a
/// real half-minute.
#[cfg(not(test))]
pub(super) const INSPECTION_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(test)]
pub(super) const INSPECTION_TIMEOUT: Duration = Duration::from_millis(20);

/// Last observed container presence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    /// The container exists, or its state could not be determined.
    Present,
    /// The engine explicitly reported the container as missing.
    Gone,
}

/// Presence shared between the poller and the refresh loop.
#[derive(Clone, Debug)]
pub(super) struct PresenceFlag(Arc<AtomicU8>);

impl PresenceFlag {
    /// Start from `Present`, so nothing is cleaned up before an inspection.
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(Presence::Present as u8)))
    }

    /// Return the latest observed presence.
    pub(super) fn get(&self) -> Presence {
        if self.0.load(Ordering::Relaxed) == Presence::Gone as u8 {
            Presence::Gone
        } else {
            Presence::Present
        }
    }

    /// Record an observation, keeping a removal once it has been seen.
    ///
    /// A container identifier never comes back after the engine reports it
    /// missing, so a later engine error must not overwrite `Gone` with
    /// `Present` and hide the removal from cleanup.
    fn set(&self, presence: Presence) {
        if presence == Presence::Gone {
            self.0.store(Presence::Gone as u8, Ordering::Relaxed);
        }
    }
}

/// Handles that stop the poller when the refresh loop finishes.
pub(super) struct Poller {
    /// Latest presence, read by the refresh loop.
    pub(super) presence: PresenceFlag,
    stop: Arc<AtomicBool>,
}

impl Poller {
    /// Prepare a poller; call [`Self::spawn`] inside a thread scope.
    pub(super) fn new() -> Self {
        Self {
            presence: PresenceFlag::new(),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Spawn the polling thread within `scope`.
    ///
    /// The thread owns a small runtime of its own so it never contends with the
    /// daemon's runtime, and the scope joins it before the daemon returns.
    pub(super) fn spawn<'scope, 'env, L>(
        &'env self,
        scope: &'scope std::thread::Scope<'scope, 'env>,
        client: &'env L,
        container: &'env str,
    ) where
        L: ContainerLifecycleClient + Sync,
    {
        scope.spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                // Without a runtime the loop keeps its last observation, which
                // is `Present`; nothing is cleaned up on a guess.
                return;
            };
            while !self.stop.load(Ordering::Relaxed) {
                self.presence
                    .set(inspect_within_bound(&runtime, client, container));
                std::thread::sleep(POLL_INTERVAL);
            }
        });
    }

    /// Stop the poller once the refresh loop has finished.
    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Default for Poller {
    fn default() -> Self {
        Self::new()
    }
}

/// Inspect the container under [`INSPECTION_TIMEOUT`].
///
/// The call is dropped when the bound elapses, which also drops the underlying
/// request, so a stalled engine cannot pin the poller thread.
pub(super) fn inspect_within_bound<L: ContainerLifecycleClient>(
    runtime: &tokio::runtime::Runtime,
    client: &L,
    container: &str,
) -> Presence {
    // The timeout future must be built inside the runtime: `tokio::time` and
    // `tokio::select!` need the reactor, which only exists inside `block_on`.
    match runtime.block_on(async {
        tokio::time::timeout(
            INSPECTION_TIMEOUT,
            EngineConnector::inspect_container_async(client, container),
        )
        .await
    }) {
        Ok(Ok(_)) => Presence::Present,
        Ok(Err(PodbotError::Container(ContainerError::NotFound { .. }))) => Presence::Gone,
        Ok(Err(error)) => {
            tracing::warn!(
                %error,
                container,
                "failed to inspect the session container; assuming it is present"
            );
            Presence::Present
        }
        Err(_elapsed) => {
            tracing::warn!(
                container,
                "container inspection timed out; assuming it is present"
            );
            Presence::Present
        }
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the sticky presence flag.

    use super::*;

    #[test]
    fn a_removal_is_never_overwritten_by_a_later_failure() {
        let flag = PresenceFlag::new();
        assert_eq!(flag.get(), Presence::Present, "the flag starts present");

        flag.set(Presence::Gone);
        // A transient inspection error after the removal must not resurrect
        // the container: cleanup would then keep a store nothing can use.
        flag.set(Presence::Present);

        assert_eq!(
            flag.get(),
            Presence::Gone,
            "a recorded removal must not revert"
        );
    }
}
