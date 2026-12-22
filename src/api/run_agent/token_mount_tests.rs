//! Run-level coverage for token-mount verification.
//!
//! A clone run must confirm the sandbox mounts the token directory before the
//! agent starts. These scenarios drive the full lifecycle with a rejected mount
//! and check that the failure propagates, no exec runs, teardown targets the
//! real container, and the host token store is cleaned up.

use std::time::Duration;

use bollard::models::{ContainerInspectResponse, MountPoint};
use rstest::rstest;

use super::lifecycle::TEARDOWN_GRACE_SECONDS;
use super::run_tests::{clone_run_config, run_request};
use super::tests::support::{Harness, MockTokenClient, created_response, token_store_is_empty};
use super::*;
use crate::error::{ConfigError, PodbotError};

/// Shape of the inspection response's mount list.
#[derive(Clone, Copy, Debug)]
enum MountCase {
    /// The engine reports no mount list at all.
    NoMountList,
    /// The engine reports an empty mount list.
    EmptyMounts,
    /// The engine reports a mount at an unrelated destination.
    UnrelatedMount,
}

impl MountCase {
    fn mounts(self) -> Option<Vec<MountPoint>> {
        match self {
            Self::NoMountList => None,
            Self::EmptyMounts => Some(Vec::new()),
            Self::UnrelatedMount => Some(vec![MountPoint {
                destination: Some(String::from("/workspace")),
                ..MountPoint::default()
            }]),
        }
    }
}

/// A token client that supplies one current installation token.
fn current_token_client() -> MockTokenClient {
    let mut client = MockTokenClient::new();
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                let now = std::time::SystemTime::now();
                crate::github::InstallationAccessToken::from_metadata(
                    String::from("initial-token"),
                    now,
                    now + Duration::from_secs(3600),
                    Duration::from_secs(300),
                )
            })
        });
    client
}

/// A missing token mount fails the run, skips the agent, tears the container
/// down once, and removes the token store.
#[rstest]
#[case::no_mount_list(MountCase::NoMountList)]
#[case::empty_mounts(MountCase::EmptyMounts)]
#[case::unrelated_mount(MountCase::UnrelatedMount)]
fn missing_token_mount_fails_the_run_and_tears_down(#[case] case: MountCase) {
    let runtime_dir = tempfile::tempdir().expect("temp dir should be created");
    let runtime_path = camino::Utf8Path::from_path(runtime_dir.path())
        .expect("temp path should be UTF-8")
        .to_owned();
    let mut harness = Harness::new();
    harness.use_runtime_dir(&runtime_path);
    harness
        .creator
        .expect_create_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(created_response()) }));
    harness
        .lifecycle
        .expect_start_container()
        .withf(|container| container == "ctr")
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
    let mounts = case.mounts();
    harness
        .lifecycle
        .expect_inspect_container()
        .times(1)
        .returning(move |_| {
            let response = ContainerInspectResponse {
                id: Some(String::from("ctr")),
                mounts: mounts.clone(),
                ..ContainerInspectResponse::default()
            };
            Box::pin(async move { Ok(response) })
        });
    harness
        .lifecycle
        .expect_stop_container()
        .withf(|container, grace| container == "ctr" && *grace == TEARDOWN_GRACE_SECONDS)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    harness
        .lifecycle
        .expect_remove_container()
        .withf(|container, force| container == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    // The agent must never start when the token store is not mounted.
    harness.exec.expect_create_exec().times(0);
    harness.exec.expect_start_exec().times(0);

    let client = current_token_client();
    let runtime_handle = harness.runtime.handle().clone();
    let runner = AgentRunner {
        token_client: Some(&client),
        runtime: &runtime_handle,
        ..harness.runner()
    };

    let result = runner.run(&clone_run_config(), &run_request());

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == "container.token_mount"
        ),
        "a missing token mount must fail with MissingRequired, got {result:?}"
    );
    assert!(
        token_store_is_empty(&runtime_path),
        "the token store must be cleaned up after a rejected mount"
    );
}
