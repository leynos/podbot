//! Container-presence and cleanup behaviour of the standalone daemon.
//!
//! Only an explicit `NotFound` means removal; any other inspection failure is
//! not proof that the sandbox has gone, so refresh continues and cleanup is
//! deferred. These cases pin that distinction directly.

use rstest::rstest;

use super::super::*;
use super::{MockLifecycleClient, inspect_response, runtime, server_error, store};
use tempfile::TempDir;

/// Outcome of the next container inspection.
#[derive(Clone, Copy, Debug)]
enum Inspection {
    Present,
    NotFound,
    Error,
}

/// Only an explicit `NotFound` means the container has gone. Any other
/// inspection failure is not proof of removal, so the daemon keeps refreshing
/// rather than tearing down a sandbox that may still be running.
#[rstest]
#[case::present(Inspection::Present, true)]
#[case::not_found(Inspection::NotFound, false)]
#[case::inspect_error(Inspection::Error, true)]
fn container_existence_drives_the_refresh_loop(
    runtime: tokio::runtime::Runtime,
    #[case] inspection: Inspection,
    #[case] expected_exists: bool,
) {
    let client = inspection_client(inspection);

    assert_eq!(
        container_exists(&client, runtime.handle(), "engine-id"),
        expected_exists
    );
}

#[derive(Clone, Copy, Debug)]
enum CleanupCase {
    ContainerGone,
    ContainerPresent,
    InspectFails,
}

impl From<CleanupCase> for Inspection {
    fn from(case: CleanupCase) -> Self {
        match case {
            CleanupCase::ContainerGone => Self::NotFound,
            CleanupCase::ContainerPresent => Self::Present,
            CleanupCase::InspectFails => Self::Error,
        }
    }
}

/// A lifecycle double whose inspection always yields `inspection`.
fn inspection_client(inspection: Inspection) -> MockLifecycleClient {
    let mut client = MockLifecycleClient::new();
    client.expect_inspect_container().returning(move |_| {
        Box::pin(async move {
            match inspection {
                Inspection::Present => Ok(inspect_response("/podbot-session", true)),
                Inspection::NotFound => Err(server_error(404)),
                Inspection::Error => Err(bollard::errors::Error::RequestTimeoutError),
            }
        })
    });
    client
}

#[rstest]
#[case::container_gone(CleanupCase::ContainerGone)]
#[case::container_present(CleanupCase::ContainerPresent)]
#[case::inspect_fails(CleanupCase::InspectFails)]
fn cleanup_follows_the_container_state(
    runtime: tokio::runtime::Runtime,
    store: (TempDir, TokenStore),
    #[case] case: CleanupCase,
) {
    let (_runtime_dir, token_store) = store;
    token_store
        .write_token("token")
        .expect("token should be written");
    let target = DaemonTarget {
        session_dir: token_store.session_dir().to_owned(),
        container: String::from("engine-id"),
    };
    let client = inspection_client(case.into());

    cleanup_if_session_ended(&client, runtime.handle(), &target, &token_store)
        .expect("cleanup should not fail for this case");

    let store_should_remain = !matches!(case, CleanupCase::ContainerGone);
    assert_eq!(
        token_store.token_path().exists(),
        store_should_remain,
        "unexpected store state for {case:?}"
    );
}
