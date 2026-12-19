//! Unit tests for the agent lifecycle.
//!
//! These tests exercise the lifecycle decisions that do not require a live
//! engine: start-failure cleanup, teardown tolerance, the credential no-op,
//! and the token-daemon failure path. Every port is a `mockall` double, so no
//! container, GitHub client, or host command is touched.

mod preparation_cancel_tests;
pub(super) mod support;

use support::*;

use rstest::rstest;

use super::daemon::{
    DaemonGuard, bounded_recovery, react_to_daemon_result, recovery_remove_timed_out,
    report_daemon_outcome,
};
use super::lifecycle::TEARDOWN_GRACE_SECONDS;
use super::*;
use crate::error::ContainerError;
use crate::error::GitHubError;

#[rstest]
fn start_failure_removes_the_created_container(mut harness: Harness) {
    harness
        .creator
        .expect_create_container()
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(created_response()) }));
    harness
        .lifecycle
        .expect_start_container()
        .withf(|container_id| container_id == "ctr")
        .times(1)
        .returning(|_| Box::pin(async { Err(server_error(500)) }));
    harness
        .lifecycle
        .expect_remove_container()
        .withf(|container_id, force| container_id == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));

    let result = harness.runner().create_and_start(&run_plan());

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::StartFailed { .. }))
        ),
        "expected StartFailed, got {result:?}"
    );
}

#[derive(Clone, Copy, Debug)]
enum TeardownCase {
    ContainerAbsent,
    StopFails,
}

#[rstest]
#[case::container_absent(TeardownCase::ContainerAbsent)]
#[case::stop_fails(TeardownCase::StopFails)]
fn teardown_reports_only_real_failures(mut harness: Harness, #[case] case: TeardownCase) {
    match case {
        TeardownCase::ContainerAbsent => {
            harness
                .lifecycle
                .expect_stop_container()
                .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
            harness
                .lifecycle
                .expect_remove_container()
                .returning(|_, _| Box::pin(async { Err(server_error(404)) }));
        }
        TeardownCase::StopFails => {
            harness
                .lifecycle
                .expect_stop_container()
                .returning(|_, _| Box::pin(async { Err(server_error(500)) }));
            harness
                .lifecycle
                .expect_remove_container()
                .returning(|_, _| Box::pin(async { Ok(()) }));
        }
    }

    let result = harness.runner().teardown("ctr");

    match case {
        TeardownCase::ContainerAbsent => {
            result.expect("a missing container should not fail teardown");
        }
        TeardownCase::StopFails => {
            assert!(
                matches!(
                    result,
                    Err(PodbotError::Container(ContainerError::StopFailed { .. }))
                ),
                "expected StopFailed, got {result:?}"
            );
        }
    }
}

#[rstest]
fn credential_copy_is_a_noop_when_both_toggles_are_disabled(mut harness: Harness) {
    // No expectations: resolving HOME or uploading would panic the mocks.
    harness.lifecycle.expect_start_container().times(0);
    let config = AppConfig {
        creds: crate::config::CredsConfig {
            copy_claude: false,
            copy_codex: false,
        },
        ..AppConfig::default()
    };

    harness
        .runner()
        .upload_credentials(
            &config,
            Target {
                container_id: "ctr",
                cancel: None,
            },
        )
        .expect("disabled credential copying should succeed without HOME");
}

#[rstest]
fn daemon_failure_stops_the_sandbox(mut harness: Harness) {
    harness
        .lifecycle
        .expect_stop_container()
        .withf(|container_id, grace| container_id == "ctr" && *grace == TEARDOWN_GRACE_SECONDS)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    let failure = PodbotError::from(GitHubError::DaemonFailed {
        message: String::from("out of retries"),
    });

    react_to_daemon_result(&Err(failure), &harness.lifecycle, "ctr");
}

#[rstest]
fn daemon_failure_forces_removal_when_the_stop_fails(mut harness: Harness) {
    harness
        .lifecycle
        .expect_stop_container()
        .withf(|container_id, grace| container_id == "ctr" && *grace == TEARDOWN_GRACE_SECONDS)
        .times(1)
        .returning(|_, _| Box::pin(async { Err(server_error(500)) }));
    // A stop the engine rejects does not release an attached exec, so a forced
    // removal must follow or the caller waits for an agent that never exits.
    harness
        .lifecycle
        .expect_remove_container()
        .withf(|container_id, force| container_id == "ctr" && *force)
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    let failure = PodbotError::from(GitHubError::DaemonFailed {
        message: String::from("out of retries"),
    });

    react_to_daemon_result(&Err(failure), &harness.lifecycle, "ctr");
}

#[rstest]
fn daemon_success_leaves_the_sandbox_running(mut harness: Harness) {
    harness.lifecycle.expect_stop_container().times(0);

    react_to_daemon_result(&Ok(()), &harness.lifecycle, "ctr");
}

#[rstest]
fn daemon_failure_outranks_the_work_error() {
    let failure = PodbotError::from(GitHubError::DaemonFailed {
        message: String::from("out of retries"),
    });
    let work_error = PodbotError::from(ContainerError::ExecFailed {
        container_id: String::from("ctr"),
        message: String::from("exec ended"),
    });

    let result = report_daemon_outcome(Err(work_error), Err(failure));

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "expected the daemon failure, got {result:?}"
    );
}

#[rstest]
fn daemon_success_returns_the_work_outcome() {
    let result = report_daemon_outcome(Ok(CommandOutcome::Success), Ok(()));

    assert_eq!(
        result.expect("successful work should pass through"),
        CommandOutcome::Success
    );
}

#[rstest]
fn dropping_the_guard_signals_shutdown() {
    let shutdown = DaemonShutdown::new();
    let signal = shutdown.subscribe();

    {
        let _guard = DaemonGuard::new(shutdown.clone());
    }

    assert!(
        signal.is_shutdown(),
        "dropping the guard should stop the daemon"
    );
}

/// A recovery call that completes returns its value.
#[rstest]
fn bounded_recovery_returns_the_future_value() {
    let value = bounded_recovery("ctr", recovery_remove_timed_out, async { Ok(5_u8) })
        .expect("the future should resolve");

    assert_eq!(value, 5);
}

/// A recovery call that fails returns the future's error unchanged.
#[rstest]
fn bounded_recovery_propagates_the_future_error() {
    let result: PodbotResult<()> = bounded_recovery("ctr", recovery_remove_timed_out, async {
        Err(PodbotError::Container(ContainerError::RemoveFailed {
            container_id: String::from("ctr"),
            message: String::from("engine down"),
        }))
    });

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::RemoveFailed { .. }))
        ),
        "the future error must propagate, got {result:?}"
    );
}

/// A recovery call that never settles is abandoned at the timeout instead of
/// blocking the daemon thread forever.
#[rstest]
fn bounded_recovery_times_out_a_pending_future() {
    let result: PodbotResult<()> =
        bounded_recovery("ctr", recovery_remove_timed_out, std::future::pending());

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::RemoveFailed { ref container_id, .. }))
                if container_id == "ctr"
        ),
        "a pending recovery call must time out as a removal failure for the real container, got {result:?}"
    );
}
