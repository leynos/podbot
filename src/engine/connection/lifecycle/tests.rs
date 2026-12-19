//! Unit tests for container lifecycle operations.

use std::fmt::Debug;

use bollard::models::{ContainerInspectResponse, ContainerSummary};
use mockall::mock;

use super::*;

mock! {
    LifecycleClient {}
    impl ContainerLifecycleClient for LifecycleClient {
        fn start_container(&self, container_id: &str) -> StartContainerFuture<'_>;
        fn stop_container(
            &self,
            container_id: &str,
            grace_seconds: i32,
        ) -> StopContainerFuture<'_>;
        fn remove_container(&self, container_id: &str, force: bool) -> RemoveContainerFuture<'_>;
        fn inspect_container(&self, container_id: &str) -> InspectContainerFuture<'_>;
        fn list_containers(&self, label_filter: &str) -> ListContainersFuture<'_>;
    }
}

fn server_error(status_code: u16) -> bollard::errors::Error {
    bollard::errors::Error::DockerResponseServerError {
        status_code,
        message: String::from("engine rejected request"),
    }
}

fn summary(id: &str) -> ContainerSummary {
    ContainerSummary {
        id: Some(String::from(id)),
        ..ContainerSummary::default()
    }
}

fn inspect_response() -> ContainerInspectResponse {
    ContainerInspectResponse {
        id: Some(String::from("ctr")),
        ..ContainerInspectResponse::default()
    }
}

/// Assert that a result carries the expected container error variant.
fn assert_container_error<T: Debug>(
    result: &Result<T, PodbotError>,
    expected: fn(&ContainerError) -> bool,
    label: &str,
) {
    let matched = matches!(&result, Err(PodbotError::Container(error)) if expected(error));
    assert!(matched, "expected {label}, got {result:?}");
}

#[tokio::test]
async fn successful_operations_report_success() {
    let mut client = MockLifecycleClient::new();
    client
        .expect_start_container()
        .returning(|_| Box::pin(async { Ok(()) }));
    client
        .expect_stop_container()
        .returning(|_, _| Box::pin(async { Ok(()) }));
    client
        .expect_remove_container()
        .returning(|_, _| Box::pin(async { Ok(()) }));
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response()) }));
    client
        .expect_list_containers()
        .returning(|_| Box::pin(async { Ok(vec![summary("ctr-1")]) }));

    assert!(
        run_engine_call(client.start_container("ctr"), "ctr", start_failed)
            .await
            .is_ok()
    );
    assert_eq!(
        EngineConnector::stop_container_async(&client, "ctr", 10)
            .await
            .expect("stop should succeed"),
        StopOutcome::Stopped
    );
    assert!(
        run_engine_call(client.remove_container("ctr", true), "ctr", remove_failed)
            .await
            .is_ok()
    );
    assert_eq!(
        run_engine_call(client.inspect_container("ctr"), "ctr", inspect_failed)
            .await
            .expect("inspect should succeed")
            .id
            .as_deref(),
        Some("ctr")
    );
    assert_eq!(
        EngineConnector::list_managed_containers_async(&client)
            .await
            .expect("list should succeed")
            .len(),
        1
    );
}

#[tokio::test]
async fn not_found_status_maps_to_not_found() {
    let mut client = MockLifecycleClient::new();
    client
        .expect_start_container()
        .returning(|_| Box::pin(async { Err(server_error(404)) }));
    client
        .expect_stop_container()
        .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
    client
        .expect_remove_container()
        .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Err(server_error(404)) }));

    let is_not_found = |error: &ContainerError| matches!(error, ContainerError::NotFound { .. });
    assert_container_error(
        &run_engine_call(client.start_container("ctr"), "ctr", start_failed).await,
        is_not_found,
        "start NotFound",
    );
    assert_container_error(
        &EngineConnector::stop_container_async(&client, "ctr", 10).await,
        is_not_found,
        "stop NotFound",
    );
    assert_container_error(
        &run_engine_call(client.remove_container("ctr", true), "ctr", remove_failed).await,
        is_not_found,
        "remove NotFound",
    );
    assert_container_error(
        &run_engine_call(client.inspect_container("ctr"), "ctr", inspect_failed).await,
        is_not_found,
        "inspect NotFound",
    );
}

#[tokio::test]
async fn stop_not_modified_reports_already_stopped() {
    let mut client = MockLifecycleClient::new();
    client
        .expect_stop_container()
        .returning(|_, _| Box::pin(async { Err(server_error(304)) }));

    let outcome = EngineConnector::stop_container_async(&client, "ctr", 10)
        .await
        .expect("304 should be a successful already-stopped outcome");

    assert_eq!(outcome, StopOutcome::AlreadyStopped);
}

#[tokio::test]
async fn engine_failures_map_to_operation_error() {
    let mut client = MockLifecycleClient::new();
    client
        .expect_start_container()
        .returning(|_| Box::pin(async { Err(server_error(500)) }));
    client
        .expect_stop_container()
        .returning(|_, _| Box::pin(async { Err(server_error(500)) }));
    client
        .expect_remove_container()
        .returning(|_, _| Box::pin(async { Err(server_error(500)) }));
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Err(server_error(500)) }));
    client
        .expect_list_containers()
        .returning(|_| Box::pin(async { Err(bollard::errors::Error::RequestTimeoutError) }));

    assert_container_error(
        &run_engine_call(client.start_container("ctr"), "ctr", start_failed).await,
        |error| matches!(error, ContainerError::StartFailed { .. }),
        "StartFailed",
    );
    assert_container_error(
        &EngineConnector::stop_container_async(&client, "ctr", 10).await,
        |error| matches!(error, ContainerError::StopFailed { .. }),
        "StopFailed",
    );
    assert_container_error(
        &run_engine_call(client.remove_container("ctr", true), "ctr", remove_failed).await,
        |error| matches!(error, ContainerError::RemoveFailed { .. }),
        "RemoveFailed",
    );
    assert_container_error(
        &run_engine_call(client.inspect_container("ctr"), "ctr", inspect_failed).await,
        |error| matches!(error, ContainerError::InspectFailed { .. }),
        "InspectFailed",
    );
    assert_container_error(
        &EngineConnector::list_managed_containers_async(&client).await,
        |error| matches!(error, ContainerError::ListFailed { .. }),
        "ListFailed",
    );
}
