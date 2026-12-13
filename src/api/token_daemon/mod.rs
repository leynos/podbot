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
    ContainerWatcher, DaemonShutdown, OctocrabAppClient, RefreshContext, TokenStore,
    build_app_client, load_private_key, run_daemon_with_watcher,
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
    let store = TokenStore::from_env(&mockable::DefaultEnv, &target.session_key)?;

    let session_key = target.session_key.clone();
    let runtime_handle = runtime.handle().clone();
    let daemon_result = runtime.block_on(async {
        let private_key = load_private_key(private_key_path)?;
        let octocrab = build_app_client(app_id, private_key)?;
        let client = OctocrabAppClient::new(octocrab);
        let clock = DefaultClock;
        let context = RefreshContext {
            client: &client,
            installation_id,
            store: &store,
            clock: &clock,
        };
        let mut signal = shutdown.subscribe();
        spawn_shutdown_signals(shutdown);
        let is_running = || container_exists(&docker, &runtime_handle, &session_key);

        run_daemon_with_watcher(
            &context,
            &mut signal,
            Some(ContainerWatcher::new(&is_running)),
        )
        .await
    });

    let cleanup = cleanup_if_session_ended(&docker, runtime.handle(), &target, &store);
    finish_with_cleanup(daemon_result, cleanup)
}

/// Resolve the container name and whether the sandbox mounts the store.
///
/// A host-mounted or otherwise unlabelled container may be managed yet not
/// mount a token directory. The daemon then writes nowhere the sandbox can
/// read, so it refuses rather than running a refresh loop with no effect.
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

    let mounts_token = inspected
        .mounts
        .unwrap_or_default()
        .iter()
        .filter_map(|mount| mount.destination.as_deref())
        .any(|destination| destination == crate::github::CONTAINER_TOKEN_DIR);
    if !mounts_token {
        return Err(ConfigError::MissingRequired {
            field: String::from("container.token_mount"),
        }
        .into());
    }

    let canonical_name = inspected
        .name
        .as_deref()
        .map(|name| name.trim_start_matches('/').to_owned())
        .filter(|name| !name.is_empty());
    Ok(DaemonTarget {
        session_key: canonical_name
            .or(inspected.id)
            .unwrap_or_else(|| String::from(container)),
        container: String::from(container),
    })
}

/// Resolved standalone-daemon target.
#[derive(Debug)]
struct DaemonTarget {
    /// Store key, matching the container name `run_agent` uses.
    session_key: String,
    /// Identifier used to re-check the container's existence.
    container: String,
}

/// Return whether the session container still exists.
fn container_exists<C: ContainerLifecycleClient + Sync>(
    client: &C,
    runtime: &tokio::runtime::Handle,
    container: &str,
) -> bool {
    !matches!(
        EngineConnector::inspect_container(runtime, client, container),
        Err(PodbotError::Container(ContainerError::NotFound { .. }))
    )
}

/// Resolve the store key for the session that owns `container`.
///
/// `run_agent` names its store after the container name, so an identifier must
/// be resolved to the same name before tokens are written. Only containers
/// carrying the podbot managed label are accepted: a daemon must not write
/// credentials for an unrelated workload.
fn resolve_session_key<C: ContainerLifecycleClient + Sync>(
    client: &C,
    runtime: &tokio::runtime::Handle,
    container: &str,
) -> PodbotResult<String> {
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

    let canonical_name = inspected
        .name
        .as_deref()
        .map(|name| name.trim_start_matches('/').to_owned())
        .filter(|name| !name.is_empty());
    Ok(canonical_name
        .or(inspected.id)
        .unwrap_or_else(|| String::from(container)))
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
