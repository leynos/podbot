//! Unit tests for container listing and stop orchestration.

use std::collections::HashMap;

use bollard::models::{
    ContainerConfig, ContainerInspectResponse, ContainerState, ContainerSummary as EngineSummary,
    ContainerSummaryStateEnum,
};
use mockall::mock;
use rstest::{fixture, rstest};

use crate::engine::{MANAGED_LABEL_KEY, MANAGED_LABEL_VALUE};
use crate::error::{ConfigError, ContainerError, PodbotError};

use super::*;

mock! {
    LifecycleClient {}
    impl ContainerLifecycleClient for LifecycleClient {
        fn start_container(&self, container_id: &str) -> crate::engine::StartContainerFuture<'_>;
        fn stop_container(
            &self,
            container_id: &str,
            grace_seconds: i32,
        ) -> crate::engine::StopContainerFuture<'_>;
        fn remove_container(
            &self,
            container_id: &str,
            force: bool,
        ) -> crate::engine::RemoveContainerFuture<'_>;
        fn inspect_container(
            &self,
            container_id: &str,
        ) -> crate::engine::InspectContainerFuture<'_>;
        fn list_containers(
            &self,
            label_filter: &str,
        ) -> crate::engine::ListContainersFuture<'_>;
    }
}

#[fixture]
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime should build")
}

fn engine_summary(id: &str, name: &str, created: i64) -> EngineSummary {
    EngineSummary {
        id: Some(String::from(id)),
        names: Some(vec![format!("/{name}")]),
        image: Some(String::from("ghcr.io/example/podbot:latest")),
        state: Some(ContainerSummaryStateEnum::RUNNING),
        status: Some(String::from("Up 2 minutes")),
        created: Some(created),
        labels: Some(HashMap::from([
            (
                String::from(MANAGED_LABEL_KEY),
                String::from(MANAGED_LABEL_VALUE),
            ),
            (
                String::from(REPOSITORY_LABEL_KEY),
                String::from("owner/name"),
            ),
            (String::from(BRANCH_LABEL_KEY), String::from("main")),
        ])),
        ..EngineSummary::default()
    }
}

fn inspect_response(running: bool, managed: bool) -> ContainerInspectResponse {
    inspect_response_with_id("ctr", running, managed)
}

fn inspect_response_with_id(id: &str, running: bool, managed: bool) -> ContainerInspectResponse {
    let mut labels = HashMap::new();
    if managed {
        labels.insert(
            String::from(MANAGED_LABEL_KEY),
            String::from(MANAGED_LABEL_VALUE),
        );
    }

    ContainerInspectResponse {
        id: Some(String::from(id)),
        state: Some(ContainerState {
            running: Some(running),
            ..ContainerState::default()
        }),
        config: Some(ContainerConfig {
            labels: Some(labels),
            ..ContainerConfig::default()
        }),
        ..ContainerInspectResponse::default()
    }
}

#[rstest]
fn list_maps_engine_records_newest_first(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_list_containers()
        .withf(|filter| filter == "io.podbot.managed=true")
        .times(1)
        .returning(|_| {
            Box::pin(async {
                Ok(vec![
                    engine_summary("old", "podbot-old", 10),
                    engine_summary("new", "podbot-new", 20),
                ])
            })
        });

    let containers =
        list_containers_with_client(&client, runtime.handle()).expect("listing should succeed");

    assert_eq!(containers.len(), 2);
    let newest = containers
        .first()
        .expect("newest container should be present");
    let oldest = containers
        .get(1)
        .expect("oldest container should be present");
    assert_eq!(newest.id, "new");
    assert_eq!(newest.name, "podbot-new");
    assert_eq!(newest.state, "running");
    assert_eq!(newest.repository.as_deref(), Some("owner/name"));
    assert_eq!(newest.branch.as_deref(), Some("main"));
    assert_eq!(oldest.id, "old");
}

#[rstest]
fn list_orders_equal_creation_times_by_identifier(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client.expect_list_containers().times(1).returning(|_| {
        Box::pin(async {
            Ok(vec![
                engine_summary("beta", "podbot-beta", 20),
                engine_summary("alpha", "podbot-alpha", 20),
            ])
        })
    });

    let containers =
        list_containers_with_client(&client, runtime.handle()).expect("listing should succeed");

    let ids: Vec<&str> = containers
        .iter()
        .map(|container| container.id.as_str())
        .collect();
    assert_eq!(ids, vec!["alpha", "beta"]);
}

#[rstest]
fn list_returns_empty_when_no_managed_containers_exist(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_list_containers()
        .returning(|_| Box::pin(async { Ok(Vec::new()) }));

    let containers = list_containers_with_client(&client, runtime.handle())
        .expect("empty listing should succeed");

    assert_eq!(containers, Vec::new());
}

#[rstest]
fn list_propagates_engine_failure(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_list_containers()
        .returning(|_| Box::pin(async { Err(bollard::errors::Error::RequestTimeoutError) }));

    let result = list_containers_with_client(&client, runtime.handle());

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::ListFailed { .. }))
        ),
        "expected ListFailed, got {result:?}"
    );
}

#[rstest]
#[case::name_matches_identifier("ctr", "ctr")]
#[case::name_differs_from_identifier("podbot-session", "ctr")]
fn stop_running_managed_container_requests_stop(
    runtime: tokio::runtime::Runtime,
    #[case] supplied: &str,
    #[case] inspected_id: &str,
) {
    let supplied_name = String::from(supplied);
    let lookup_name = supplied_name.clone();
    let inspected = String::from(inspected_id);
    let inspected_for_stop = inspected.clone();

    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .withf(move |container| container == lookup_name)
        .times(1)
        .returning(move |_| {
            let id = inspected.clone();
            Box::pin(async move { Ok(inspect_response_with_id(&id, true, true)) })
        });
    client
        .expect_stop_container()
        .withf(move |container, grace| {
            container == inspected_for_stop && *grace == STOP_GRACE_SECONDS
        })
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));

    let outcome = stop_container_with_client(&client, runtime.handle(), &supplied_name)
        .expect("stop should succeed");

    assert_eq!(outcome, CommandOutcome::Success);
}

#[rstest]
fn blank_identifier_is_rejected_by_the_injected_stop_entry_point(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client.expect_inspect_container().times(0);
    client.expect_stop_container().times(0);

    let result = stop_container_with_client(&client, runtime.handle(), "   ");

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == "container"
        ),
        "expected MissingRequired, got {result:?}"
    );
}

#[rstest]
fn stop_already_stopped_container_is_noop_success(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response(false, true)) }));
    client.expect_stop_container().times(0);

    let outcome = stop_container_with_client(&client, runtime.handle(), "ctr")
        .expect("already-stopped stop should succeed");

    assert_eq!(outcome, CommandOutcome::Success);
}

#[rstest]
fn stop_unmanaged_container_is_refused(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response(true, false)) }));
    client.expect_stop_container().times(0);

    let result = stop_container_with_client(&client, runtime.handle(), "ctr");

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::NotManaged { ref container }))
                if container == "ctr"
        ),
        "expected NotManaged, got {result:?}"
    );
}

#[rstest]
fn stop_unknown_container_reports_not_found(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client.expect_inspect_container().returning(|_| {
        Box::pin(async {
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404,
                message: String::from("no such container"),
            })
        })
    });

    let result = stop_container_with_client(&client, runtime.handle(), "ctr");

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::NotFound { ref container }))
                if container == "ctr"
        ),
        "expected NotFound, got {result:?}"
    );
}

#[test]
fn blank_container_identifier_is_rejected_before_engine_work() {
    let result = validate_container_identifier("   ");

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == "container"
        ),
        "expected MissingRequired, got {result:?}"
    );
}
