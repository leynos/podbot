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
use crate::engine::{ContainerLifecycleClient, EngineConnector, is_managed};
use crate::error::{ConfigError, ContainerError, PodbotError, Result as PodbotResult};
use crate::github::{
    ContainerWatcher, DaemonShutdown, GitHubInstallationTokenClient, OctocrabAppClient,
    RefreshContext, TokenStore, build_app_client, load_private_key, run_daemon_with_watcher,
};

mod presence;

use presence::{Poller, Presence};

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

/// Resolve the host store directory and immutable identifier for a container.
///
/// A managed container that does not mount the token directory writes nowhere
/// the sandbox can read, so the daemon refuses rather than running a refresh
/// loop with no effect.
fn resolve_target<C: ContainerLifecycleClient + Sync>(
    client: &C,
    runtime: &tokio::runtime::Handle,
    container: &str,
) -> PodbotResult<DaemonTarget> {
    let inspected = EngineConnector::inspect_container(runtime, client, container)?;
    let labels = inspected
        .config
        .as_ref()
        .and_then(|config| config.labels.as_ref());
    if !is_managed(labels) {
        return Err(ContainerError::NotManaged {
            container: String::from(container),
        }
        .into());
    }

    // The host side of the mount is the authoritative store: a renamed
    // container keeps its mount, so resolving the directory from the name
    // would diverge from what the sandbox actually reads.
    let token_mount = inspected
        .mounts
        .unwrap_or_default()
        .into_iter()
        .find(|mount| mount.destination.as_deref() == Some(crate::github::CONTAINER_TOKEN_DIR))
        .ok_or_else(|| {
            PodbotError::from(ConfigError::MissingRequired {
                field: String::from("container.token_mount"),
            })
        })?;
    // The token directory is mounted read-only. A writable mount at the same
    // path is a workspace, and writing a token into it or deleting it on
    // cleanup would corrupt operator data.
    if token_mount.rw == Some(true) {
        return Err(ConfigError::InvalidValue {
            field: String::from("container.token_mount"),
            reason: String::from("the token mount must be read-only"),
        }
        .into());
    }
    let session_dir = token_mount
        .source
        .filter(|source| !source.trim().is_empty())
        .map(camino::Utf8PathBuf::from)
        .ok_or_else(|| {
            PodbotError::from(ConfigError::MissingRequired {
                field: String::from("container.token_mount"),
            })
        })?;

    // Prefer the immutable identifier so later liveness checks survive a
    // rename; fall back to the caller value when the engine omits it.
    let engine_id = inspected
        .id
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| String::from(container));
    Ok(DaemonTarget {
        session_dir,
        container: engine_id,
    })
}

/// Resolved standalone-daemon target.
#[derive(Debug)]
struct DaemonTarget {
    /// Host session directory the container mounts read-only.
    session_dir: camino::Utf8PathBuf,
    /// Immutable identifier used to re-check the container's existence.
    container: String,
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
fn cleanup_if_session_ended<C: ContainerLifecycleClient + Sync>(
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

/// The store under decision plus the poller's final observation.
///
/// Grouping them keeps [`cleanup_if_session_ended`] within the project's
/// argument limit without implying the two travel independently.
struct CleanupScope<'a> {
    /// Host store that may need removing.
    store: &'a TokenStore,
    /// Last presence the poller observed.
    last_seen: Presence,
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
