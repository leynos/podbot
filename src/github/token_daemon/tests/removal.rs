//! Container-removal races for the refresh daemon.

use super::*;

#[rstest]
fn a_write_during_removal_is_compensated(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    // The write happens, and the post-write re-check finds the container
    // gone: removal landed during the write.
    let watcher_check = || false;
    let watcher = ContainerWatcher::new(&watcher_check);
    let context = RefreshContext {
        client: &MockTokenClient::new(),
        installation_id: 42,
        store: &store,
        clock: &DefaultClock,
    };

    runtime.block_on(async {
        persist_token(&context, &token(), Some(watcher)).expect("persist should not fail");
    });

    assert!(
        !store.session_dir().exists(),
        "a write racing removal must not leave a store behind"
    );
}

#[rstest]
fn refresh_wait_stops_when_the_container_disappears(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    // The container is present at the start of the wait and disappears while
    // it is active, rather than being absent before the wait begins.
    let checks = Arc::new(AtomicUsize::new(0));
    let checks_for_watcher = Arc::clone(&checks);
    let watcher_check = move || checks_for_watcher.fetch_add(1, Ordering::SeqCst) < 2;
    let watcher = ContainerWatcher::new(&watcher_check);

    runtime.block_on(async {
        let started = tokio::time::Instant::now();
        let keep_refreshing =
            wait_for_refresh(&token(), &DefaultClock, &mut signal, Some(watcher)).await;

        assert!(
            !keep_refreshing,
            "a removed container must stop the refresh wait"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "removal must interrupt the wait promptly"
        );
    });
    drop(store);
}

#[rstest]
fn removal_interrupts_a_pending_acquisition(daemon: DaemonHarness) {
    let DaemonHarness { runtime, store, .. } = daemon;
    let shutdown = DaemonShutdown::new();
    let mut signal = shutdown.subscribe();
    // The container disappears shortly after the request starts.
    let checks = Arc::new(AtomicUsize::new(0));
    let checks_for_watcher = Arc::clone(&checks);
    let watcher_check = move || checks_for_watcher.fetch_add(1, Ordering::SeqCst) < 2;
    let watcher = ContainerWatcher::new(&watcher_check);
    let mut client = MockTokenClient::new();
    client
        .expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| Box::pin(std::future::pending()));

    runtime.block_on(async {
        let clock = DefaultClock;
        let context = RefreshContext {
            client: &client,
            installation_id: 42,
            store: &store,
            clock: &clock,
        };
        let result = acquire_once(&context, &mut signal, Some(watcher)).await;

        assert!(
            matches!(result, Ok(None)),
            "removal should release a pending acquisition, got {result:?}"
        );
    });
}
