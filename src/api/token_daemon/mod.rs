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

use super::CommandOutcome;

/// Run the token refresh daemon for a container.
///
/// The identifier may be an engine ID or a container name; both resolve to the
/// session name that keys
/// `$XDG_RUNTIME_DIR/podbot/<container_name>/ghapp_token`. The daemon stops
/// when `shutdown` is triggered or token acquisition fails closed.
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
    let runtime = super::create_runtime()?;
    let docker = super::connect_engine(config)?;
    let target = resolve_target(&docker, runtime.handle(), validated_id)?;
    let store = TokenStore::at_mounted_dir(&mockable::DefaultEnv, &target.session_dir)?;

    // `build_app_client` spawns a Tower buffer task, so the client must be
    // built while a runtime context is active.
    let client = {
        let _entered = runtime.enter();
        build_app_client(app_id, load_private_key(private_key_path)?).map(OctocrabAppClient::new)?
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

    run_session(&session, shutdown)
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
fn run_session<L, T>(
    session: &DaemonSession<'_, L, T>,
    shutdown: DaemonShutdown,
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
    let mut signal = shutdown.subscribe();
    let daemon_result = session.runtime.block_on(async {
        spawn_shutdown_signals(shutdown);
        let is_running =
            || container_exists(session.lifecycle, session.runtime.handle(), engine_id);

        run_daemon_with_watcher(
            &context,
            &mut signal,
            Some(ContainerWatcher::new(&is_running)),
        )
        .await
    });

    let cleanup = cleanup_if_session_ended(
        session.lifecycle,
        session.runtime.handle(),
        session.target,
        session.store,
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

/// Return whether the session container still exists.
///
/// Only an explicit `NotFound` counts as removal. Any other inspection failure
/// is not proof that the sandbox has gone, so the watcher keeps refreshing,
/// but the error is reported rather than being silently read as presence.
fn container_exists<C: ContainerLifecycleClient + Sync>(
    client: &C,
    runtime: &tokio::runtime::Handle,
    container: &str,
) -> bool {
    match EngineConnector::inspect_container(runtime, client, container) {
        Ok(_) => true,
        Err(PodbotError::Container(ContainerError::NotFound { .. })) => false,
        Err(error) => {
            tracing::warn!(
                %error,
                container,
                "failed to inspect the session container; treating it as still running"
            );
            true
        }
    }
}

/// Remove the store only once its container has gone.
///
/// While the container exists, the running session owns the mounted token
/// file. Once the container has been removed the store is debris, and the
/// daemon that discovers this is the right place to clean it up.
fn cleanup_if_session_ended<C: ContainerLifecycleClient + Sync>(
    client: &C,
    runtime: &tokio::runtime::Handle,
    target: &DaemonTarget,
    store: &TokenStore,
) -> PodbotResult<()> {
    match EngineConnector::inspect_container(runtime, client, &target.container) {
        Ok(_) => Ok(()),
        Err(PodbotError::Container(ContainerError::NotFound { .. })) => store.cleanup(),
        Err(error) => {
            tracing::warn!(
                %error,
                container = %target.container,
                "failed to check the container before token-store cleanup"
            );
            Ok(())
        }
    }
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

/// Stop the daemon when the operator or the service manager asks it to.
///
/// Each signal gets its own watcher, so whichever arrives first requests
/// shutdown and the other simply never fires before the runtime is dropped.
fn spawn_shutdown_signals(shutdown: DaemonShutdown) {
    let ctrl_c = shutdown.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            ctrl_c.shutdown();
        }
    });
    spawn_sigterm(shutdown);
}

/// Stop the daemon on `SIGTERM`, which is how systemd asks it to exit.
#[cfg(unix)]
fn spawn_sigterm(shutdown: DaemonShutdown) {
    use tokio::signal::unix::{SignalKind, signal};

    tokio::spawn(async move {
        let Ok(mut terminate) = signal(SignalKind::terminate()) else {
            // Registration fails only when the runtime has no signal driver;
            // the Ctrl-C watcher still covers interactive use.
            return;
        };
        // `recv` resolves only when the signal arrives; the value itself
        // carries no information beyond that.
        let _signal = terminate.recv().await;
        shutdown.shutdown();
    });
}

/// Stop the daemon on `SIGTERM` where the platform exposes one.
#[cfg(not(unix))]
const fn spawn_sigterm(_shutdown: DaemonShutdown) {}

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
