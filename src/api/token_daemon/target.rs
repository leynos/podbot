//! Target resolution and token-mount policy for the standalone daemon.
//!
//! The daemon must identify a managed container, find the host directory its
//! read-only token mount exposes, and refuse mounts that would write into
//! operator data. Keeping this policy out of the composition module separates
//! the container inspection from the refresh loop that consumes its result.

use crate::engine::{ContainerLifecycleClient, EngineConnector, is_managed};
use crate::error::{ConfigError, ContainerError, PodbotError, Result as PodbotResult};

/// Resolved standalone-daemon target.
#[derive(Debug)]
pub(super) struct DaemonTarget {
    /// Host session directory the container mounts read-only.
    pub(super) session_dir: camino::Utf8PathBuf,
    /// Immutable identifier used to re-check the container's existence.
    pub(super) container: String,
}

/// Resolve the host store directory and immutable identifier for a container.
///
/// A managed container that does not mount the token directory writes nowhere
/// the sandbox can read, so the daemon refuses rather than running a refresh
/// loop with no effect.
pub(super) fn resolve_target<C: ContainerLifecycleClient + Sync>(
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
