//! Blocking lifecycle entry points.
//!
//! These wrappers exist for callers that already own a Tokio runtime handle
//! and cannot await, such as the CLI orchestration paths. They are kept apart
//! from the async operations so each module describes one calling style.

use bollard::models::{ContainerInspectResponse, ContainerSummary};

use super::super::exec::block_on_runtime_handle as block_on_runtime;
use super::{
    ContainerLifecycleClient, EngineConnector, PodbotError, StopOutcome, inspect_failed,
    remove_failed, run_engine_call, start_failed,
};

impl EngineConnector {
    /// Start a container using a caller-owned runtime handle.
    ///
    /// # Parameters
    /// - `runtime`: Handle of the runtime the caller already owns.
    /// - `client`: Lifecycle port to drive, usually the engine adapter.
    /// - `container_id`: Engine identifier or name of the created container.
    ///
    /// # Returns
    /// `Ok(())` once the engine reports the container started.
    ///
    /// # Errors
    ///
    /// Returns `ContainerError::NotFound` for an unknown container and
    /// `ContainerError::StartFailed` for other engine failures.
    pub fn start_container<C: ContainerLifecycleClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        container_id: &str,
    ) -> Result<(), PodbotError> {
        block_on_runtime(
            runtime,
            run_engine_call(
                client.start_container(container_id),
                container_id,
                start_failed,
            ),
        )
    }

    /// Stop a container using a caller-owned runtime handle.
    ///
    /// # Parameters
    /// - `runtime`: Handle of the runtime the caller already owns.
    /// - `client`: Lifecycle port to drive, usually the engine adapter.
    /// - `container_id`: Engine identifier or name of the container to stop.
    /// - `grace_seconds`: Seconds the engine waits for a clean exit before it
    ///   kills the process.
    ///
    /// # Returns
    /// [`StopOutcome::Stopped`] when the container was running, or
    /// [`StopOutcome::AlreadyStopped`] when the engine reports `304`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::stop_container_async`].
    pub fn stop_container<C: ContainerLifecycleClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        container_id: &str,
        grace_seconds: i32,
    ) -> Result<StopOutcome, PodbotError> {
        block_on_runtime(
            runtime,
            Self::stop_container_async(client, container_id, grace_seconds),
        )
    }

    /// Force-remove a container using a caller-owned runtime handle.
    ///
    /// # Parameters
    /// - `runtime`: Handle of the runtime the caller already owns.
    /// - `client`: Lifecycle port to drive, usually the engine adapter.
    /// - `container_id`: Engine identifier or name of the container to remove.
    ///
    /// # Returns
    /// `Ok(())` once the engine reports the container removed. Removal is
    /// always forced, so a running container is removed too.
    ///
    /// # Errors
    ///
    /// Returns `ContainerError::NotFound` for an unknown container and
    /// `ContainerError::RemoveFailed` for other engine failures.
    pub fn remove_container<C: ContainerLifecycleClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        container_id: &str,
    ) -> Result<(), PodbotError> {
        block_on_runtime(
            runtime,
            run_engine_call(
                client.remove_container(container_id, true),
                container_id,
                remove_failed,
            ),
        )
    }

    /// Inspect a container using a caller-owned runtime handle.
    ///
    /// # Parameters
    /// - `runtime`: Handle of the runtime the caller already owns.
    /// - `client`: Lifecycle port to drive, usually the engine adapter.
    /// - `container_id`: Engine identifier or name of the container to inspect.
    ///
    /// # Returns
    /// The engine's inspect response, carrying the immutable identifier,
    /// labels, mounts, and state.
    ///
    /// # Errors
    ///
    /// Returns `ContainerError::NotFound` for an unknown container and
    /// `ContainerError::InspectFailed` for other engine failures.
    pub fn inspect_container<C: ContainerLifecycleClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        container_id: &str,
    ) -> Result<ContainerInspectResponse, PodbotError> {
        block_on_runtime(
            runtime,
            run_engine_call(
                client.inspect_container(container_id),
                container_id,
                inspect_failed,
            ),
        )
    }

    /// List managed containers using a caller-owned runtime handle.
    ///
    /// # Parameters
    /// - `runtime`: Handle of the runtime the caller already owns.
    /// - `client`: Lifecycle port to drive, usually the engine adapter.
    ///
    /// # Returns
    /// Summaries of the containers carrying the podbot managed label.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::list_managed_containers_async`].
    pub fn list_managed_containers<C: ContainerLifecycleClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
    ) -> Result<Vec<ContainerSummary>, PodbotError> {
        block_on_runtime(runtime, Self::list_managed_containers_async(client))
    }
}
