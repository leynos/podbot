//! Container-presence and cleanup behaviour of the standalone daemon.
//!
//! Only an explicit `NotFound` means removal; any other inspection failure is
//! not proof that the sandbox has gone, so refresh continues and cleanup is
//! deferred. These cases pin that distinction directly.

use rstest::rstest;
use tempfile::TempDir;

use super::super::presence::{Presence, inspect_within_bound};
use super::super::{CleanupScope, DaemonTarget, TokenStore, cleanup_if_session_ended};
use super::{MockLifecycleClient, inspect_response, server_error, store};
use crate::error::{ContainerError, PodbotError};

/// Outcome of the next container inspection.
#[derive(Clone, Copy, Debug)]
enum Inspection {
    Present,
    NotFound,
    Error,
}

impl From<Inspection> for Presence {
    fn from(inspection: Inspection) -> Self {
        match inspection {
            Inspection::Present | Inspection::Error => Self::Present,
            Inspection::NotFound => Self::Gone,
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

/// Only an explicit `NotFound` means the container has gone. Any other
/// inspection failure is not proof of removal, so the daemon keeps refreshing
/// rather than tearing down a sandbox that may still be running.
#[rstest]
#[case::present(Inspection::Present)]
#[case::not_found(Inspection::NotFound)]
#[case::inspect_error(Inspection::Error)]
fn inspection_treats_only_not_found_as_removal(#[case] inspection: Inspection) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let client = inspection_client(inspection);

    assert_eq!(
        inspect_within_bound(&runtime, &client, "engine-id"),
        Presence::from(inspection)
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

#[rstest]
#[case::container_gone(CleanupCase::ContainerGone)]
#[case::container_present(CleanupCase::ContainerPresent)]
#[case::inspect_fails(CleanupCase::InspectFails)]
fn cleanup_follows_the_container_state(#[case] case: CleanupCase, store: (TempDir, TokenStore)) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let (_runtime_dir, token_store) = store;
    token_store
        .write_token("token")
        .expect("token should be written");
    let target = DaemonTarget {
        session_dir: token_store.session_dir().to_owned(),
        container: String::from("engine-id"),
    };
    let client = inspection_client(case.into());

    let result = cleanup_if_session_ended(
        &client,
        &runtime,
        &target,
        &CleanupScope {
            store: &token_store,
            last_seen: Presence::Present,
        },
    );
    match case {
        // An unconfirmed removal must surface: success would hide a store that
        // nothing is tracking any more.
        CleanupCase::InspectFails => assert!(
            result.is_err(),
            "an unconfirmed removal must report the inspection error"
        ),
        CleanupCase::ContainerGone | CleanupCase::ContainerPresent => {
            result.expect("cleanup should not fail for this case");
        }
    }

    let store_should_remain = !matches!(case, CleanupCase::ContainerGone);
    assert_eq!(
        token_store.token_path().exists(),
        store_should_remain,
        "unexpected store state for {case:?}"
    );
}

/// A populated store, an engine target, and a current-thread runtime shared by
/// the cleanup cases.
fn cleanup_fixture(
    store: (TempDir, TokenStore),
) -> (tokio::runtime::Runtime, TempDir, TokenStore, DaemonTarget) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let (runtime_dir, token_store) = store;
    token_store
        .write_token("token")
        .expect("token should be written");
    let target = DaemonTarget {
        session_dir: token_store.session_dir().to_owned(),
        container: String::from("engine-id"),
    };
    (runtime, runtime_dir, token_store, target)
}

/// A poller that reported removal is trusted even when the closing inspection
/// fails, so the store is still cleaned up once the sandbox has gone.
#[rstest]
fn a_confirmed_removal_cleans_up_when_the_closing_inspection_fails(store: (TempDir, TokenStore)) {
    let (runtime, _runtime_dir, token_store, target) = cleanup_fixture(store);
    // No inspection is expected: a confirmed removal short-circuits the check.
    let client = MockLifecycleClient::new();

    cleanup_if_session_ended(
        &client,
        &runtime,
        &target,
        &CleanupScope {
            store: &token_store,
            last_seen: Presence::Gone,
        },
    )
    .expect("cleanup after a confirmed removal should succeed");

    assert!(
        !token_store.token_path().exists(),
        "a confirmed removal must remove the store"
    );
}

/// A lifecycle double whose inspection never settles, so the timeout path
/// runs.
fn pending_inspection_client() -> MockLifecycleClient {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(std::future::pending()));
    client
}

/// A poller inspection that never returns is abandoned at the timeout, so the
/// refresh loop is not held open by a stalled engine.
#[rstest]
fn a_pending_inspection_times_out_as_present() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let client = pending_inspection_client();

    let outcome = inspect_within_bound(&runtime, &client, "engine-id");

    assert_eq!(
        outcome,
        Presence::Present,
        "a timed-out inspection is an unknown state, treated as still present"
    );
}

/// A cleanup inspection that never returns times out as an unconfirmed
/// removal: the store is kept and the caller sees the failure.
#[rstest]
fn a_pending_cleanup_inspection_keeps_the_store(store: (TempDir, TokenStore)) {
    let (runtime, _runtime_dir, token_store, target) = cleanup_fixture(store);
    let client = pending_inspection_client();

    let result = cleanup_if_session_ended(
        &client,
        &runtime,
        &target,
        &CleanupScope {
            store: &token_store,
            last_seen: Presence::Present,
        },
    );

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::InspectFailed {
                ref container_id,
                ..
            })) if container_id == "engine-id"
        ),
        "a timed-out inspection must surface as InspectFailed for the real container, got {result:?}"
    );
    assert!(
        token_store.token_path().exists(),
        "a timed-out inspection must leave the store in place"
    );
}
