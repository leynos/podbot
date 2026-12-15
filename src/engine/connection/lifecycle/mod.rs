//! Container lifecycle operations behind an injectable client seam.
//!
//! Podbot start, stop, remove, inspect, and list operations all go through
//! [`ContainerLifecycleClient`]. Production code uses the `Bollard` `Docker`
//! implementation; tests inject a `mockall` double. The helpers on
//! [`EngineConnector`] translate engine errors into semantic
//! [`crate::error::ContainerError`] variants.

use bollard::errors::Error as BollardError;
use bollard::models::ContainerSummary;

use super::EngineConnector;
use crate::error::{ContainerError, PodbotError};

mod blocking;
mod client;

pub use client::{
    ContainerLifecycleClient, InspectContainerFuture, ListContainersFuture, RemoveContainerFuture,
    StartContainerFuture, StopContainerFuture,
};

const NOT_FOUND_STATUS_CODE: u16 = 404;
const NOT_MODIFIED_STATUS_CODE: u16 = 304;

/// Outcome of a stop request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// The container was running and is now stopped.
    Stopped,
    /// The container was already stopped when the request arrived.
    AlreadyStopped,
}

impl EngineConnector {
    /// Stop a container using an injected lifecycle client.
    ///
    /// A `304 Not Modified` response means the container was already stopped
    /// and maps to [`StopOutcome::AlreadyStopped`] rather than an error.
    ///
    /// # Parameters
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
    /// Returns `ContainerError::NotFound` for an unknown container and
    /// `ContainerError::StopFailed` for other engine failures.
    pub async fn stop_container_async<C: ContainerLifecycleClient>(
        client: &C,
        container_id: &str,
        grace_seconds: i32,
    ) -> Result<StopOutcome, PodbotError> {
        match client.stop_container(container_id, grace_seconds).await {
            Ok(()) => Ok(StopOutcome::Stopped),
            Err(error) if status_code(&error) == Some(NOT_MODIFIED_STATUS_CODE) => {
                Ok(StopOutcome::AlreadyStopped)
            }
            Err(error) => Err(map_engine_error(&error, container_id, stop_failed)),
        }
    }

    /// Start a previously created container using an injected client.
    ///
    /// # Parameters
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
    pub async fn start_container_async<C: ContainerLifecycleClient>(
        client: &C,
        container_id: &str,
    ) -> Result<(), PodbotError> {
        run_engine_call(
            client.start_container(container_id),
            container_id,
            start_failed,
        )
        .await
    }

    /// Inspect a container using an injected lifecycle client.
    ///
    /// # Parameters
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
    pub async fn inspect_container_async<C: ContainerLifecycleClient>(
        client: &C,
        container_id: &str,
    ) -> Result<bollard::models::ContainerInspectResponse, PodbotError> {
        run_engine_call(
            client.inspect_container(container_id),
            container_id,
            inspect_failed,
        )
        .await
    }

    /// Force-remove a container using an injected lifecycle client.
    ///
    /// # Parameters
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
    pub async fn remove_container_async<C: ContainerLifecycleClient>(
        client: &C,
        container_id: &str,
    ) -> Result<(), PodbotError> {
        run_engine_call(
            client.remove_container(container_id, true),
            container_id,
            remove_failed,
        )
        .await
    }

    /// List running podbot-managed containers.
    ///
    /// The managed filter is applied here rather than accepted from the
    /// caller: an arbitrary `label=value` filter would otherwise let a caller
    /// list containers podbot does not own.
    ///
    /// # Parameters
    /// - `client`: Lifecycle port to drive, usually the engine adapter.
    ///
    /// # Returns
    /// Summaries of the running containers carrying the podbot managed label.
    ///
    /// # Errors
    ///
    /// Returns `ContainerError::ListFailed` when the engine rejects the list
    /// request.
    pub async fn list_managed_containers_async<C: ContainerLifecycleClient>(
        client: &C,
    ) -> Result<Vec<ContainerSummary>, PodbotError> {
        let filter = super::managed_label_filter();
        client.list_containers(&filter).await.map_err(|error| {
            PodbotError::from(ContainerError::ListFailed {
                message: error.to_string(),
            })
        })
    }
}

fn not_found(container_id: &str) -> PodbotError {
    PodbotError::from(ContainerError::NotFound {
        container: String::from(container_id),
    })
}

/// Failure details shared by the per-operation error constructors.
struct FailureContext<'a> {
    /// Container the failed operation targeted.
    container_id: &'a str,
    /// Engine message describing the failure.
    message: String,
}

/// Run one engine call, mapping a 404 to `NotFound` and other failures through
/// the operation's error constructor.
async fn run_engine_call<T, F>(
    future: F,
    container_id: &str,
    build: fn(FailureContext<'_>) -> ContainerError,
) -> Result<T, PodbotError>
where
    F: std::future::Future<Output = Result<T, BollardError>>,
{
    future
        .await
        .map_err(|error| map_engine_error(&error, container_id, build))
}

/// Map an engine failure for one container operation.
fn map_engine_error(
    error: &BollardError,
    container_id: &str,
    build: fn(FailureContext<'_>) -> ContainerError,
) -> PodbotError {
    if status_code(error) == Some(NOT_FOUND_STATUS_CODE) {
        return not_found(container_id);
    }
    let failure = FailureContext {
        container_id,
        message: error.to_string(),
    };
    PodbotError::from(build(failure))
}

fn start_failed(failure: FailureContext<'_>) -> ContainerError {
    let container_id = String::from(failure.container_id);
    ContainerError::StartFailed {
        container_id,
        message: failure.message,
    }
}

fn stop_failed(failure: FailureContext<'_>) -> ContainerError {
    let container_id = String::from(failure.container_id);
    ContainerError::StopFailed {
        container_id,
        message: failure.message,
    }
}

fn remove_failed(failure: FailureContext<'_>) -> ContainerError {
    let container_id = String::from(failure.container_id);
    ContainerError::RemoveFailed {
        container_id,
        message: failure.message,
    }
}

fn inspect_failed(failure: FailureContext<'_>) -> ContainerError {
    let container_id = String::from(failure.container_id);
    ContainerError::InspectFailed {
        container_id,
        message: failure.message,
    }
}

/// Extract the HTTP status code from a Docker response error.
const fn status_code(error: &BollardError) -> Option<u16> {
    match error {
        BollardError::DockerResponseServerError { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
