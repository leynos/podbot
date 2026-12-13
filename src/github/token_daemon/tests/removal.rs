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
    let watcher_check = || false;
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
