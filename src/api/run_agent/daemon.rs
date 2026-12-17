//! Token-refresh daemon wiring for a running agent container.
//!
//! The daemon keeps the host-side token file current while the attached exec
//! blocks. If refresh fails closed, the sandbox is stopped so the agent cannot
//! outlive its credential, and the daemon's error becomes the reported
//! failure.

use std::time::Duration;

use crate::api::CommandOutcome;
use crate::engine::{ContainerLifecycleClient, EngineConnector};
use crate::error::{ConfigError, ContainerError, PodbotError, Result as PodbotResult};
use crate::github::{
    DaemonShutdown, DaemonShutdownSignal, InstallationAccessToken, RefreshContext,
    run_daemon_with_token,
};

use super::request::RunPlan;

/// Inputs for a run whose token the refresh daemon keeps current.
pub(super) struct DaemonRun<'a> {
    /// Validated run plan.
    pub(super) plan: &'a RunPlan,
    /// Engine container identifier.
    pub(super) container_id: &'a str,
    /// Token acquired before the container started.
    pub(super) initial_token: Option<InstallationAccessToken>,
}

/// Signals daemon shutdown when dropped, including while unwinding.
///
/// `std::thread::scope` joins spawned threads before it resumes unwinding, so
/// a guard is the only way a panic in the attached work can stop a daemon that
/// is waiting for its next refresh deadline.
pub(super) struct DaemonGuard(DaemonShutdown);

impl DaemonGuard {
    /// Take ownership of the shutdown handle.
    pub(super) const fn new(shutdown: DaemonShutdown) -> Self {
        Self(shutdown)
    }

    /// Request shutdown through the owned handle.
    pub(super) fn signal(&self) {
        self.0.shutdown();
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

/// Run the refresh loop on the daemon thread's own runtime.
pub(super) fn daemon_loop(
    context: &RefreshContext<'_>,
    mut shutdown: DaemonShutdownSignal,
    initial: InstallationAccessToken,
) -> PodbotResult<()> {
    let runtime = super::super::create_runtime()?;
    runtime.block_on(run_daemon_with_token(context, &mut shutdown, initial))
}

/// Resolve the installation identifier from the validated run plan.
pub(super) fn installation_id_from_plan(plan: &RunPlan) -> PodbotResult<u64> {
    plan.installation_id.ok_or_else(|| {
        ConfigError::MissingRequired {
            field: String::from("github.installation_id"),
        }
        .into()
    })
}

/// Stop the sandbox when the daemon reports a terminal failure.
///
/// Kept separate from the scoped thread body so the failure branch stays a
/// single level deep inside the closure.
pub(super) fn react_to_daemon_result<L: ContainerLifecycleClient + Sync>(
    result: &PodbotResult<()>,
    lifecycle: &L,
    container_id: &str,
) {
    if result.is_err() {
        stop_after_daemon_failure(lifecycle, container_id);
    }
}

/// Upper bound for each recovery call after a daemon failure.
///
/// The graceful stop already waits out the engine's grace period, so a stalled
/// request is not a slow stop; it is an engine the daemon must not wait on
/// indefinitely. Each call is dropped when the bound elapses, which also drops
/// the underlying request.
#[cfg(not(test))]
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(60);

/// A short bound under test so a timing-out recovery case does not sleep for a
/// real minute.
#[cfg(test)]
const RECOVERY_TIMEOUT: Duration = Duration::from_millis(20);

/// Stop the sandbox after the refresh daemon fails closed.
///
/// A graceful stop that the engine rejects does not release an attached exec,
/// so a force-remove follows. Either outcome leaves the caller's exec with a
/// dead container, which is what unblocks the attached work; the daemon error
/// is still the failure reported to the caller.
///
/// Both calls are bounded. A recovery request that never returns must not hold
/// the daemon thread, and dropping the future releases it. The calls run on a
/// private runtime, so no caller-owned handle is involved.
fn stop_after_daemon_failure<L: ContainerLifecycleClient + Sync>(
    lifecycle: &L,
    container_id: &str,
) {
    let stop = bounded_recovery(
        container_id,
        recovery_stop_timed_out,
        EngineConnector::stop_container_async(
            lifecycle,
            container_id,
            super::lifecycle::TEARDOWN_GRACE_SECONDS,
        ),
    );
    let Err(stop_error) = stop else {
        return;
    };
    tracing::warn!(
        %stop_error,
        container_id,
        "failed to stop the sandbox after token refresh failure; forcing removal"
    );
    if let Err(remove_error) = bounded_recovery(
        container_id,
        recovery_remove_timed_out,
        bounded_removal(lifecycle, container_id),
    ) {
        tracing::warn!(
            %remove_error,
            container_id,
            "failed to remove the sandbox after token refresh failure"
        );
    }
}

/// Force-remove the container, bounded by [`RECOVERY_TIMEOUT`].
async fn bounded_removal<L: ContainerLifecycleClient>(
    lifecycle: &L,
    container_id: &str,
) -> PodbotResult<()> {
    EngineConnector::remove_container_async(lifecycle, container_id).await
}

/// Run one recovery call under [`RECOVERY_TIMEOUT`] on a private runtime.
///
/// The daemon thread has no runtime of its own once the refresh loop has
/// returned, so a small current-thread runtime drives the call. A timeout is a
/// typed failure; the caller logs it and keeps unwinding.
pub(super) fn bounded_recovery<F, T>(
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
            field: String::from("daemon.recovery_runtime"),
            reason: error.to_string(),
        })?;
    // Build the timeout inside the runtime so `tokio::time` has a reactor to
    // register its timer with.
    runtime
        .block_on(async { tokio::time::timeout(RECOVERY_TIMEOUT, future).await })
        .unwrap_or_else(|_| {
            // The bound is a fixed constant, not a configuration value, so a
            // timeout is an engine failure the caller can match on rather than
            // a complaint about the configuration.
            Err(on_timeout(
                String::from(container_id),
                format!("the engine did not answer within {RECOVERY_TIMEOUT:?}"),
            ))
        })
}

/// Build the typed failure for a recovery stop that outran its bound.
pub(super) const fn recovery_stop_timed_out(container_id: String, message: String) -> PodbotError {
    PodbotError::Container(ContainerError::StopFailed {
        container_id,
        message,
    })
}

/// Build the typed failure for a recovery removal that outran its bound.
pub(super) const fn recovery_remove_timed_out(
    container_id: String,
    message: String,
) -> PodbotError {
    PodbotError::Container(ContainerError::RemoveFailed {
        container_id,
        message,
    })
}

/// Report the daemon's failure ahead of any work error it caused.
///
/// The work error is most often the attached exec ending because the sandbox
/// was stopped, so reporting it instead would hide the reason for teardown.
pub(super) fn report_daemon_outcome(
    work_result: PodbotResult<CommandOutcome>,
    daemon_result: PodbotResult<()>,
) -> PodbotResult<CommandOutcome> {
    match daemon_result {
        Ok(()) => work_result,
        Err(daemon_error) => {
            if let Err(work_error) = &work_result {
                tracing::warn!(
                    %work_error,
                    "agent work failed after the token refresh daemon failed"
                );
            }
            Err(daemon_error)
        }
    }
}

/// Convert a daemon-thread panic into a recoverable failure.
pub(super) fn daemon_thread_panicked() -> PodbotError {
    crate::error::GitHubError::DaemonFailed {
        message: String::from("token refresh daemon thread panicked"),
    }
    .into()
}

/// Inputs for running the refresh daemon on its own thread.
///
/// On a terminal failure the sandbox is stopped and the attached exec is
/// cancelled, so the caller is released even when recovery cannot remove the
/// container.
pub(super) struct DaemonThread<'a, L> {
    /// Token client, installation id, store, and clock for the refresh loop.
    pub(super) context: &'a RefreshContext<'a>,
    /// Shutdown signal the daemon watches.
    pub(super) signal: DaemonShutdownSignal,
    /// Token acquired before the container started.
    pub(super) initial: InstallationAccessToken,
    /// Lifecycle port used to stop the sandbox on failure.
    pub(super) lifecycle: &'a L,
    /// Engine container identifier to stop.
    pub(super) container_id: &'a str,
    /// Attached-exec cancellation released on daemon failure.
    pub(super) cancel: &'a crate::engine::CancelToken,
}

/// Run the refresh daemon and react to its result on the daemon thread.
pub(super) fn run_daemon_thread<L: ContainerLifecycleClient + Sync>(
    thread: DaemonThread<'_, L>,
) -> PodbotResult<()> {
    let result = run_daemon_catching_panic(thread.context, thread.signal, thread.initial);
    react_to_daemon_result(&result, thread.lifecycle, thread.container_id);
    if result.is_err() {
        thread.cancel.cancel();
    }
    result
}

/// Run the daemon loop, converting a panic into a recoverable failure so the
/// sandbox still stops rather than waiting for the agent to exit.
pub(super) fn run_daemon_catching_panic(
    context: &RefreshContext<'_>,
    signal: DaemonShutdownSignal,
    initial: InstallationAccessToken,
) -> PodbotResult<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        daemon_loop(context, signal, initial)
    }))
    .unwrap_or_else(|_| Err(daemon_thread_panicked()))
}
