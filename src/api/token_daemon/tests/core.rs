//! Session-level tests for the standalone token daemon.
//!
//! The daemon core is injected with ports so a whole run can be driven without
//! an engine or GitHub: shutdown handling, refresh failure, and the
//! container-scoped store cleanup are each observed directly.

use std::time::Duration;

use mockall::mock;
use rstest::rstest;
use tempfile::TempDir;

use super::super::*;
use super::{MockLifecycleClient, inspect_response, server_error};
use crate::error::GitHubError;

mock! {
    TokenClient {}
    impl crate::github::GitHubInstallationTokenClient for TokenClient {
        fn acquire_installation_token(
            &self,
            installation_id: u64,
            expiry_buffer: Duration,
        ) -> crate::github::BoxFuture<'_, Result<crate::github::InstallationAccessToken, GitHubError>>;
    }
}

/// A populated store plus the ports for one daemon run. Keeping them together
/// means each test only arranges the port behaviour it exercises.
struct Ports {
    /// Keeps the temporary runtime directory alive for the test's duration.
    _runtime_dir: TempDir,
    store: TokenStore,
    lifecycle: MockLifecycleClient,
    token_client: MockTokenClient,
}

impl Ports {
    /// Build ports over a store that already holds one token.
    fn new(lifecycle: MockLifecycleClient, token_client: MockTokenClient) -> Self {
        let runtime_dir =
            tempfile::tempdir().expect("temporary runtime directory should be created");
        let path =
            camino::Utf8Path::from_path(runtime_dir.path()).expect("temp path should be UTF-8");
        let store = TokenStore::new(path, "session-1").expect("token store should be created");
        store.write_token("token").expect("token should be written");
        Self {
            _runtime_dir: runtime_dir,
            store,
            lifecycle,
            token_client,
        }
    }

    /// Run the daemon core once over these ports.
    fn run(
        &self,
        runtime: &tokio::runtime::Runtime,
        shutdown: &DaemonShutdown,
    ) -> PodbotResult<CommandOutcome> {
        let target = DaemonTarget {
            session_dir: self.store.session_dir().to_owned(),
            container: String::from("engine-id"),
        };
        let clock = mockable::DefaultClock;
        let session = DaemonSession {
            lifecycle: &self.lifecycle,
            runtime,
            target: &target,
            store: &self.store,
            token_client: &self.token_client,
            installation_id: 42,
            clock: &clock,
        };
        run_session(&session, shutdown)
    }
}

/// A lifecycle double that always reports the container present, plus a token
/// client that refuses to acquire anything.
fn idle_ports(present: bool) -> Ports {
    let mut lifecycle = MockLifecycleClient::new();
    lifecycle.expect_inspect_container().returning(move |_| {
        Box::pin(async move {
            if present {
                Ok(inspect_response("/podbot-session", true))
            } else {
                Err(server_error(404))
            }
        })
    });
    let mut token_client = MockTokenClient::new();
    token_client.expect_acquire_installation_token().never();
    Ports::new(lifecycle, token_client)
}

#[rstest]
fn run_session_stops_immediately_when_shutdown_is_already_requested() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let ports = idle_ports(true);
    let shutdown = DaemonShutdown::new();
    shutdown.shutdown();

    let outcome = ports
        .run(&runtime, &shutdown)
        .expect("shutdown should be a clean stop");

    assert_eq!(outcome, CommandOutcome::Success);
    assert!(
        ports.store.token_path().exists(),
        "a running container keeps its mounted token file"
    );
}

#[rstest]
fn run_session_removes_the_store_once_its_container_is_gone() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let ports = idle_ports(false);
    let shutdown = DaemonShutdown::new();
    shutdown.shutdown();

    let outcome = ports
        .run(&runtime, &shutdown)
        .expect("shutdown should be a clean stop");

    assert_eq!(outcome, CommandOutcome::Success);
    assert!(
        !ports.store.token_path().exists(),
        "the store is debris once its container has gone"
    );
}

#[rstest]
fn run_session_reports_a_terminal_refresh_failure() {
    // A paused clock skips the retry backoff without sleeping in real time.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("paused runtime should build");
    let mut lifecycle = MockLifecycleClient::new();
    lifecycle
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response("/podbot-session", true)) }));
    let mut token_client = MockTokenClient::new();
    token_client
        .expect_acquire_installation_token()
        .times(crate::github::DEFAULT_MAX_ATTEMPTS as usize)
        .returning(|_, _| {
            Box::pin(async {
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("github unavailable"),
                })
            })
        });
    let ports = Ports::new(lifecycle, token_client);

    let result = ports.run(&runtime, &DaemonShutdown::new());

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "exhausting the retry budget must fail closed, got {result:?}"
    );
    assert!(
        ports.store.token_path().exists(),
        "a running container still owns its token file after a daemon failure"
    );
}

/// A lifecycle double whose inspection never settles, so the poller holds an
/// inspection open across the run.
fn pending_inspection_lifecycle() -> MockLifecycleClient {
    let mut lifecycle = MockLifecycleClient::new();
    lifecycle
        .expect_inspect_container()
        .returning(|_| Box::pin(std::future::pending()));
    lifecycle
}

/// `run_session` returns after shutdown even while a poller inspection is
/// pending. The poller is joined when the scope closes, so the inspection's
/// timeout is what lets that join complete; without it the daemon would never
/// exit. This is the session-level counterpart to the helper test.
///
/// The inspection timeout is 20 ms under test, so a regression to "no timeout"
/// shows up as a hang that CI's job deadline catches, and a regression to the
/// production 30 s bound shows up in the elapsed-time assertion below.
#[rstest]
fn run_session_returns_after_shutdown_with_a_pending_inspection() {
    let ports = Ports::new(pending_inspection_lifecycle(), MockTokenClient::new());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime should build");
    let shutdown = DaemonShutdown::new();
    shutdown.shutdown();

    let started = std::time::Instant::now();
    // The pending cleanup inspection times out as an unconfirmed removal, so
    // the result is an error — but it *returns* rather than hanging, which is
    // the property under test.
    let result = ports.run(&runtime, &shutdown);

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a pending inspection must be bounded by the test timeout, took {:?}",
        started.elapsed()
    );
    assert!(
        result.is_err(),
        "a pending cleanup inspection leaves removal unconfirmed"
    );
}
