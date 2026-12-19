//! Token-refresh daemon orchestration.
//!
//! Resolves GitHub App credentials, builds the Octocrab client, and runs the
//! shared refresh loop against a host-side [`TokenStore`]. The store key is
//! the container name, the same key `run_agent` uses, so a daemon started
//! against an engine identifier refreshes the file the sandbox has mounted.
//!
//! The store is removed only once its container has also gone. While the
//! container exists, the session owns the mounted token file and removing the
//! directory underneath it would break refresh.

use mockable::DefaultClock;

use crate::config::AppConfig;
use crate::engine::ContainerLifecycleClient;
use crate::error::{ConfigError, PodbotError, Result as PodbotResult};
use crate::github::{
    ContainerWatcher, DaemonShutdown, GitHubInstallationTokenClient, OctocrabAppClient,
    RefreshContext, TokenStore, build_app_client, load_private_key, run_daemon_with_watcher,
};

mod cleanup;
mod presence;
mod target;

use cleanup::{CleanupScope, cleanup_if_session_ended};
use presence::{Poller, Presence};
use target::{DaemonTarget, resolve_target};

use super::CommandOutcome;

/// Run the token refresh daemon for a container.
///
/// # Parameters
/// - `config`: Engine settings used to connect to the container engine, and the
///   complete GitHub App credentials (`app_id`, `installation_id`, and
///   `private_key_path`) used to acquire installation tokens.
/// - `container_id`: Engine identifier or container name of a managed container.
///   Both resolve to the session name that keys
///   `$XDG_RUNTIME_DIR/podbot/<container-name>/ghapp_token`.
/// - `shutdown`: Handle whose `shutdown()` ends the refresh loop. Signal
///   handling is the caller's responsibility, so a library embedder decides how
///   Ctrl-C or `SIGTERM` maps onto it.
///
/// # Returns
/// `CommandOutcome::Success` once the loop has stopped cleanly and any
/// container-scoped cleanup has finished.
///
/// # Errors
///
/// Returns configuration errors for incomplete GitHub credentials or a blank
/// container identifier, `ContainerError::NotFound` for an unknown container,
/// `ContainerError::NotManaged` for a container podbot does not own, and
/// GitHub errors when the token cannot be acquired or persisted.
pub fn run_token_daemon(
    config: &AppConfig,
    container_id: &str,
    shutdown: DaemonShutdown,
) -> PodbotResult<CommandOutcome> {
    let validated_id = validate_container_id(container_id)?;
    config.github.validate()?;
    let (app_id, installation_id, private_key_path) = github_credentials(config)?;
    // The daemon's runtime lives for the whole refresh loop and is dropped
    // here, so a Tokio caller must not own that destruction.
    let container = String::from(validated_id);
    super::run_blocking(move || {
        let runtime = super::create_runtime()?;
        let docker = super::connect_engine(config)?;
        let target = resolve_target(&docker, runtime.handle(), &container)?;
        let store = TokenStore::at_mounted_dir(&mockable::DefaultEnv, &target.session_dir)?;

        // `build_app_client` spawns a Tower buffer task, so the client must be
        // built while a runtime context is active.
        let client = {
            let _entered = runtime.enter();
            build_app_client(app_id, load_private_key(private_key_path)?)
                .map(OctocrabAppClient::new)?
        };
        let clock = DefaultClock;
        let session = DaemonSession {
            lifecycle: &docker,
            runtime: &runtime,
            target: &target,
            store: &store,
            token_client: &client,
            installation_id,
            clock: &clock,
        };

        run_session(&session, &shutdown)
    })
}

/// Injected dependencies for one standalone daemon run.
///
/// Grouping them keeps [`run_session`] within the project's argument limit and
/// lets the daemon be driven end to end with test doubles.
struct DaemonSession<'a, L, T> {
    /// Lifecycle port used for the container watcher and post-run cleanup.
    lifecycle: &'a L,
    /// Runtime the refresh loop executes on.
    runtime: &'a tokio::runtime::Runtime,
    /// Container and store location resolved from the live container.
    target: &'a DaemonTarget,
    /// Host-side store receiving refreshed tokens.
    store: &'a TokenStore,
    /// Token acquisition port.
    token_client: &'a T,
    /// GitHub App installation identifier.
    installation_id: u64,
    /// Clock used to schedule refreshes.
    clock: &'a dyn mockable::Clock,
}

/// Refresh tokens for `session.target` until shutdown, failure, or removal.
///
/// The store is removed only once its container has also gone, so a daemon
/// that stops while the sandbox keeps running leaves the mounted file intact.
///
/// Liveness is polled on a scoped thread rather than inline: a synchronous
/// inspection would block the refresh loop's own shutdown and deadline
/// branches, so a stalled engine call could hold the daemon hostage.
fn run_session<L, T>(
    session: &DaemonSession<'_, L, T>,
    shutdown: &DaemonShutdown,
) -> PodbotResult<CommandOutcome>
where
    L: ContainerLifecycleClient + Sync,
    T: GitHubInstallationTokenClient,
{
    let engine_id = session.target.container.as_str();
    let context = RefreshContext {
        client: session.token_client,
        installation_id: session.installation_id,
        store: session.store,
        clock: session.clock,
    };
    let poller = Poller::new();
    let mut signal = shutdown.subscribe();
    let session_result = std::thread::scope(|scope| {
        poller.spawn(scope, session.lifecycle, engine_id);
        let daemon_result = session.runtime.block_on(async {
            let is_running = || poller.presence.get() == Presence::Present;
            run_daemon_with_watcher(
                &context,
                &mut signal,
                Some(ContainerWatcher::new(&is_running)),
            )
            .await
        });
        poller.stop();
        (daemon_result, poller.presence.get())
    });

    let (daemon_result, last_seen) = session_result;
    let cleanup = cleanup_if_session_ended(
        session.lifecycle,
        session.runtime,
        session.target,
        &CleanupScope {
            store: session.store,
            last_seen,
        },
    );
    finish_with_cleanup(daemon_result, cleanup)
}

/// Reject blank container identifiers before any engine or GitHub work.
fn validate_container_id(container_id: &str) -> PodbotResult<&str> {
    if container_id.trim().is_empty() {
        return Err(ConfigError::MissingRequired {
            field: String::from("container_id"),
        }
        .into());
    }
    Ok(container_id)
}

/// Extract validated GitHub credentials.
pub(super) fn github_credentials(
    config: &AppConfig,
) -> PodbotResult<(u64, u64, &camino::Utf8Path)> {
    let app_id = config
        .github
        .app_id
        .ok_or_else(|| ConfigError::MissingRequired {
            field: String::from("github.app_id"),
        })?;
    let installation_id =
        config
            .github
            .installation_id
            .ok_or_else(|| ConfigError::MissingRequired {
                field: String::from("github.installation_id"),
            })?;
    let private_key_path =
        config
            .github
            .private_key_path
            .as_deref()
            .ok_or_else(|| ConfigError::MissingRequired {
                field: String::from("github.private_key_path"),
            })?;

    Ok((app_id, installation_id, private_key_path))
}

/// Preserve the daemon error while still reporting cleanup failures.
fn finish_with_cleanup(
    daemon_result: Result<(), PodbotError>,
    cleanup_result: Result<(), PodbotError>,
) -> PodbotResult<CommandOutcome> {
    match (daemon_result, cleanup_result) {
        (Ok(()), Ok(())) => Ok(CommandOutcome::Success),
        (Ok(()), Err(error)) | (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup_error)) => {
            tracing::warn!(
                %cleanup_error,
                "failed to remove the token store after a daemon failure"
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests;
