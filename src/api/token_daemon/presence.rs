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

    fn set(&self, presence: Presence) {
        self.0.store(presence as u8, Ordering::Relaxed);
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
                    .set(inspect_presence(client, runtime.handle(), container));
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

/// Inspect the container, mapping only `NotFound` to [`Presence::Gone`].
///
/// A transient engine failure must not tear down a sandbox that may still be
/// running, so it is reported and treated as "still present".
pub(super) fn inspect_presence<L: ContainerLifecycleClient + Sync>(
    client: &L,
    runtime: &tokio::runtime::Handle,
    container: &str,
) -> Presence {
    match EngineConnector::inspect_container(runtime, client, container) {
        Ok(_) => Presence::Present,
        Err(PodbotError::Container(ContainerError::NotFound { .. })) => Presence::Gone,
        Err(error) => {
            tracing::warn!(
                %error,
                container,
                "failed to inspect the session container; assuming it is present"
            );
            Presence::Present
        }
    }
}
