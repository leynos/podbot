//! Unit tests for the token-refresh daemon core.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use camino::Utf8Path;
use mockable::DefaultClock;
use mockall::mock;
use rstest::{fixture, rstest};
use tempfile::TempDir;

use super::*;
use crate::error::GitHubError;

mock! {
    TokenClient {}
    impl GitHubInstallationTokenClient for TokenClient {
        fn acquire_installation_token(
            &self,
            installation_id: u64,
            expiry_buffer: Duration,
        ) -> crate::github::BoxFuture<'_, Result<InstallationAccessToken, GitHubError>>;
    }
}

/// Isolated runtime and token store shared by the daemon scenarios.
struct DaemonHarness {
    /// Current-thread runtime with time paused.
    runtime: tokio::runtime::Runtime,
    /// Store the daemon writes through.
    store: TokenStore,
    /// Keeps the runtime directory alive for the whole test.
    _runtime_dir: TempDir,
}

#[fixture]
fn daemon() -> DaemonHarness {
    let runtime_dir = tempfile::tempdir().expect("temp dir should be created");
    let path = Utf8Path::from_path(runtime_dir.path()).expect("temp path should be UTF-8");
    let store = TokenStore::new(path, "session-1").expect("token store should be created");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("paused runtime should build");

    DaemonHarness {
        runtime,
        store,
        _runtime_dir: runtime_dir,
    }
}

fn token() -> InstallationAccessToken {
    named_token("token-value")
}

/// A valid token whose secret is `value`, so tests can tell writes apart.
fn named_token(value: &str) -> InstallationAccessToken {
    let now = SystemTime::now();
    InstallationAccessToken::from_metadata(
        String::from(value),
        now,
        now + Duration::from_secs(60 * 60),
        DEFAULT_EXPIRY_BUFFER,
    )
    .expect("token metadata should be valid")
}

/// Poll a condition, advancing paused time between checks.
///
/// Virtual time advances only while the runtime is idle, so a spawned task
/// still needs a poll before its effect is observable.
async fn wait_until(mut condition: impl FnMut() -> bool) {
    for _ in 0..5_000 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Read the token file through the crate's capability-based filesystem, which
/// the test policy prefers over `std::fs`.
fn read_token(path: &Utf8Path) -> Option<String> {
    let (parent, file_name) = (path.parent()?, path.file_name()?);
    let dir = cap_std::fs_utf8::Dir::open_ambient_dir(parent, cap_std::ambient_authority()).ok()?;
    dir.read_to_string(file_name).ok()
}

mod removal;

#[rstest]
fn daemon_writes_token_and_refreshes_before_expiry(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let refreshes_for_mock = Arc::clone(&refreshes);
    let mut client = MockTokenClient::new();

    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(named_token("initial")) }));
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(move |_, _| {
            let refresh_count = Arc::clone(&refreshes_for_mock);
            Box::pin(async move {
                refresh_count.fetch_add(1, Ordering::SeqCst);
                Ok(named_token("refreshed"))
            })
        });

    let token_path = store.token_path().to_path_buf();
    runtime.block_on(async move {
        let handle = tokio::spawn(async move {
            let clock = DefaultClock;
            let context = RefreshContext {
                client: &client,
                installation_id: 42,
                store: &store,
                clock: &clock,
            };
            run_daemon(&context, &mut signal).await
        });

        // Wait for the first token to be persisted, then move virtual time past
        // the refresh deadline. Advancing before the daemon registers its timer
        // would leave the deadline beyond the test's horizon.
        wait_until(|| read_token(&token_path).is_some_and(|value| value == "initial")).await;
        tokio::time::advance(Duration::from_secs(56 * 60)).await;
        // Wait for the refreshed value to land. Requesting shutdown before the
        // refresh returns would discard it, and the file would still hold the
        // initial token, so this also proves persistence happens.
        wait_until(|| refreshes.load(Ordering::SeqCst) > 0).await;
        wait_until(|| read_token(&token_path).is_some_and(|value| value == "refreshed")).await;
        shutdown.shutdown();
        handle
            .await
            .expect("daemon task should join")
            .expect("daemon should stop cleanly");
    });
}

#[rstest]
fn daemon_retries_transient_failures(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    let mut client = MockTokenClient::new();

    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("temporary outage"),
                })
            })
        });
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(token()) }));

    let store_for_task = store.clone();
    let token_path = store.token_path().to_path_buf();
    runtime.block_on(async move {
        let handle = tokio::spawn(async move {
            let clock = DefaultClock;
            let context = RefreshContext {
                client: &client,
                installation_id: 42,
                store: &store_for_task,
                clock: &clock,
            };
            run_daemon(&context, &mut signal).await
        });

        // Let the backoff elapse and the retry write the token, then stop the
        // daemon before its refresh deadline.
        tokio::time::advance(Duration::from_secs(2)).await;
        wait_until(|| token_path.exists()).await;
        shutdown.shutdown();

        handle
            .await
            .expect("daemon task should join")
            .expect("daemon should recover after a retry");
    });
    assert!(
        store.token_path().exists(),
        "retry success should write the token"
    );
}

#[rstest]
fn daemon_fails_closed_after_exhausting_retries(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    let mut client = MockTokenClient::new();

    client
        .expect_acquire_installation_token()
        .times(DEFAULT_MAX_ATTEMPTS as usize)
        .returning(|_, _| {
            Box::pin(async {
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("permanent outage"),
                })
            })
        });

    let result = runtime.block_on(async {
        let clock = DefaultClock;
        let context = RefreshContext {
            client: &client,
            installation_id: 42,
            store: &store,
            clock: &clock,
        };
        run_daemon(&context, &mut signal).await
    });

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "expected a terminal daemon failure, got {result:?}"
    );
    assert!(
        !store.token_path().exists(),
        "failed acquisition must not write a token"
    );
}

#[rstest]
fn shutdown_before_start_skips_acquisition(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    shutdown.shutdown();
    let mut client = MockTokenClient::new();
    client.expect_acquire_installation_token().times(0);

    runtime
        .block_on(async {
            let clock = DefaultClock;
            let context = RefreshContext {
                client: &client,
                installation_id: 42,
                store: &store,
                clock: &clock,
            };
            run_daemon(&context, &mut signal).await
        })
        .expect("pre-requested shutdown should return success");
}

#[rstest]
fn shutdown_during_acquisition_discards_the_token(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    let shutdown_for_acquire = shutdown.clone();
    let mut client = MockTokenClient::new();

    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(move |_, _| {
            let acquire_shutdown = shutdown_for_acquire.clone();
            Box::pin(async move {
                // Shutdown arrives while the acquisition is in flight; the
                // successful result must not be published afterwards.
                acquire_shutdown.shutdown();
                Ok(token())
            })
        });

    runtime
        .block_on(async {
            let clock = DefaultClock;
            let context = RefreshContext {
                client: &client,
                installation_id: 42,
                store: &store,
                clock: &clock,
            };
            run_daemon(&context, &mut signal).await
        })
        .expect("shutdown during acquisition should stop cleanly");
    assert!(
        !store.token_path().exists(),
        "a token acquired after shutdown must not be written"
    );
}

#[rstest]
fn shutdown_interrupts_retry_backoff(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_for_mock = Arc::clone(&attempts);
    let mut client = MockTokenClient::new();

    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(move |_, _| {
            attempts_for_mock.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("temporary outage"),
                })
            })
        });

    runtime.block_on(async move {
        let handle = tokio::spawn(async move {
            let clock = DefaultClock;
            let context = RefreshContext {
                client: &client,
                installation_id: 42,
                store: &store,
                clock: &clock,
            };
            run_daemon(&context, &mut signal).await
        });

        while attempts.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        shutdown.shutdown();

        handle
            .await
            .expect("daemon task should join")
            .expect("shutdown during backoff should stop cleanly");
    });
}

#[rstest]
fn shutdown_interrupts_a_pending_acquisition(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    let shutdown_for_timer = shutdown.clone();
    let mut client = MockTokenClient::new();

    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| Box::pin(std::future::pending()));

    runtime.block_on(async move {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            shutdown_for_timer.shutdown();
        });

        let clock = DefaultClock;
        let context = RefreshContext {
            client: &client,
            installation_id: 42,
            store: &store,
            clock: &clock,
        };
        let result = acquire_once(&context, &mut signal, None).await;

        assert!(
            matches!(result, Ok(None)),
            "a pending acquisition should stop on shutdown, got {result:?}"
        );
    });
}

#[test]
fn backoff_doubles_up_to_the_cap() {
    assert_eq!(backoff_delay(1), Duration::from_secs(1));
    assert_eq!(backoff_delay(2), Duration::from_secs(2));
    assert_eq!(backoff_delay(3), Duration::from_secs(4));
    assert_eq!(backoff_delay(10), MAX_BACKOFF);
}
