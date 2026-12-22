//! The lifecycle port and its `Bollard` adapter.
//!
//! [`ContainerLifecycleClient`] is the driven port the orchestration code
//! depends on. Keeping the port and its production adapter together leaves the
//! parent module free to describe the error-mapping operations that callers
//! actually use.

use std::future::Future;
use std::pin::Pin;

use bollard::Docker;
use bollard::errors::Error as BollardError;
use bollard::models::{ContainerInspectResponse, ContainerSummary};
use bollard::query_parameters::{ListContainersOptionsBuilder, StopContainerOptionsBuilder};

/// Boxed future returned by [`ContainerLifecycleClient::start_container`].
pub type StartContainerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), BollardError>> + Send + 'a>>;

/// Boxed future returned by [`ContainerLifecycleClient::stop_container`].
pub type StopContainerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), BollardError>> + Send + 'a>>;

/// Boxed future returned by [`ContainerLifecycleClient::remove_container`].
pub type RemoveContainerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), BollardError>> + Send + 'a>>;

/// Boxed future returned by [`ContainerLifecycleClient::inspect_container`].
pub type InspectContainerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ContainerInspectResponse, BollardError>> + Send + 'a>>;

/// Boxed future returned by [`ContainerLifecycleClient::list_containers`].
pub type ListContainersFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<ContainerSummary>, BollardError>> + Send + 'a>>;

/// Behaviour required to manage container lifecycle state.
///
/// The trait keeps orchestration testable without a live daemon.
pub trait ContainerLifecycleClient {
    /// Start a previously created container.
    ///
    /// # Parameters
    /// - `container_id`: Engine identifier or name of the created container.
    ///
    /// # Returns
    /// A future that resolves to `Ok(())` once the engine has started it.
    ///
    /// # Errors
    /// The future resolves to the engine's error, which callers map through
    /// [`EngineConnector::start_container`].
    fn start_container(&self, container_id: &str) -> StartContainerFuture<'_>;

    /// Stop a running container, waiting up to `grace_seconds` before killing
    /// it.
    ///
    /// # Parameters
    /// - `container_id`: Engine identifier or name of the container to stop.
    /// - `grace_seconds`: Seconds the engine waits for a clean exit before it
    ///   kills the process.
    ///
    /// # Returns
    /// A future that resolves to `Ok(())` once the container has stopped.
    ///
    /// # Errors
    /// The future resolves to the engine's error, including the `304` response
    /// that [`EngineConnector::stop_container_async`] maps to
    /// [`super::StopOutcome::AlreadyStopped`].
    fn stop_container(&self, container_id: &str, grace_seconds: i32) -> StopContainerFuture<'_>;

    /// Remove a container, optionally forcing removal of a running container.
    ///
    /// # Parameters
    /// - `container_id`: Engine identifier or name of the container to remove.
    /// - `force`: When true, remove even a running container; when false, the
    ///   engine refuses to remove one that is still running.
    ///
    /// # Returns
    /// A future that resolves to `Ok(())` once the container has been removed.
    ///
    /// # Errors
    /// The future resolves to the engine's error, including `NotFound` for a
    /// container that has already gone.
    fn remove_container(&self, container_id: &str, force: bool) -> RemoveContainerFuture<'_>;

    /// Inspect a container for state and labels.
    ///
    /// # Parameters
    /// - `container_id`: Engine identifier or name of the container to inspect.
    ///
    /// # Returns
    /// A future that resolves to the engine's inspect response, carrying the
    /// immutable identifier, labels, mounts, and state.
    ///
    /// # Errors
    /// The future resolves to the engine's error, where a `404` response means
    /// the container does not exist.
    fn inspect_container(&self, container_id: &str) -> InspectContainerFuture<'_>;

    /// List running containers matching a single `label=value` filter.
    ///
    /// # Parameters
    /// - `label_filter`: One `key=value` filter, such as the managed label, so
    ///   callers cannot widen the listing to unrelated containers.
    ///
    /// # Returns
    /// A future that resolves to the matching container summaries.
    ///
    /// # Errors
    /// The future resolves to the engine's error when the request fails.
    fn list_containers(&self, label_filter: &str) -> ListContainersFuture<'_>;
}

impl ContainerLifecycleClient for Docker {
    fn start_container(&self, container_id: &str) -> StartContainerFuture<'_> {
        let owned_id = String::from(container_id);
        Box::pin(async move { Self::start_container(self, &owned_id, None).await })
    }

    fn stop_container(&self, container_id: &str, grace_seconds: i32) -> StopContainerFuture<'_> {
        let owned_id = String::from(container_id);
        let options = StopContainerOptionsBuilder::new().t(grace_seconds).build();
        Box::pin(async move { Self::stop_container(self, &owned_id, Some(options)).await })
    }

    fn remove_container(&self, container_id: &str, force: bool) -> RemoveContainerFuture<'_> {
        let owned_id = String::from(container_id);
        let options = bollard::query_parameters::RemoveContainerOptionsBuilder::new()
            .force(force)
            .build();
        Box::pin(async move { Self::remove_container(self, &owned_id, Some(options)).await })
    }

    fn inspect_container(&self, container_id: &str) -> InspectContainerFuture<'_> {
        let owned_id = String::from(container_id);
        Box::pin(async move { Self::inspect_container(self, &owned_id, None).await })
    }

    fn list_containers(&self, label_filter: &str) -> ListContainersFuture<'_> {
        let mut filters = std::collections::HashMap::new();
        filters.insert(String::from("label"), vec![String::from(label_filter)]);
        let options = ListContainersOptionsBuilder::new()
            .all(false)
            .filters(&filters)
            .build();
        Box::pin(async move { Self::list_containers(self, Some(options)).await })
    }
}
