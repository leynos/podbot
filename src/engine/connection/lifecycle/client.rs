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
    fn start_container(&self, container_id: &str) -> StartContainerFuture<'_>;

    /// Stop a running container, waiting up to `grace_seconds` before killing it.
    fn stop_container(&self, container_id: &str, grace_seconds: i32) -> StopContainerFuture<'_>;

    /// Remove a container, optionally forcing removal of a running container.
    fn remove_container(&self, container_id: &str, force: bool) -> RemoveContainerFuture<'_>;

    /// Inspect a container for state and labels.
    fn inspect_container(&self, container_id: &str) -> InspectContainerFuture<'_>;

    /// List running containers matching a single `label=value` filter.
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
