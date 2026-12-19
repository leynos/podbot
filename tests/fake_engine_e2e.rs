//! Binary-level orchestration tests against a fake Docker API server.
//!
//! These tests run the real `podbot` executable with `--engine-socket`
//! pointed at a Unix-socket Docker API double. They exercise the full CLI
//! boundary for `ps`, `stop`, `run`, and the token-daemon refusal paths, and
//! assert the engine requests each command actually issued.

#![cfg(all(feature = "cli", feature = "experimental"))]

mod fake_engine_helpers;

use fake_engine_helpers::FakeEngineConfig;
use fake_engine_helpers::scenario::{
    CTR_DAEMON, CTR_STOP, CliCommand, DaemonRefusal, ExpectedRequest, ListedContainer, StopTarget,
    requested, run_host_mount_session, summary, write_token_daemon_config,
};
use rstest::rstest;

#[test]
fn ps_lists_managed_containers_newest_first() {
    let mut config = FakeEngineConfig::new();
    config.list = vec![
        summary(ListedContainer::Older),
        summary(ListedContainer::Newer),
    ];
    let engine = fake_engine_helpers::FakeEngine::start(config).expect("fake engine should start");

    let output = fake_engine_helpers::scenario::run_cli(&engine, None, CliCommand::Ps);

    assert!(output.status.success(), "ps must succeed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("CONTAINER ID"), "missing heading: {stdout}");
    assert!(
        stdout.contains("owner/name"),
        "missing repository: {stdout}"
    );
    assert!(stdout.contains("main"), "missing branch: {stdout}");
    let newer = stdout
        .find(ListedContainer::Newer.name())
        .expect("newer container should be listed");
    let older = stdout
        .find(ListedContainer::Older.name())
        .expect("older container should be listed");
    assert!(newer < older, "newest container should be listed first");
    assert!(requested(&engine, ExpectedRequest::LIST_CONTAINERS));
}

#[test]
fn ps_reports_an_empty_listing() {
    let engine = fake_engine_helpers::FakeEngine::start(FakeEngineConfig::new())
        .expect("fake engine should start");

    let output = fake_engine_helpers::scenario::run_cli(&engine, None, CliCommand::Ps);

    assert!(output.status.success(), "ps must succeed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "No podbot containers are running.");
}

#[rstest]
#[case::managed(StopTarget::Managed)]
#[case::unmanaged(StopTarget::Unmanaged)]
fn stop_handles_managed_and_unmanaged_containers(#[case] target: StopTarget) {
    let mut config = FakeEngineConfig::new();
    config
        .inspections
        .insert(String::from(CTR_STOP.text()), target.inspect_response());
    let engine = fake_engine_helpers::FakeEngine::start(config).expect("fake engine should start");

    let output = fake_engine_helpers::scenario::run_cli(&engine, None, CliCommand::Stop(CTR_STOP));

    if matches!(target, StopTarget::Managed) {
        assert!(output.status.success(), "stop must succeed: {output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("Stopped container ctr-1"), "{stdout}");
        assert!(requested(&engine, ExpectedRequest::INSPECT_STOPPED));
        assert!(requested(&engine, ExpectedRequest::STOP_STOPPED));
    } else {
        assert!(!output.status.success(), "stop must refuse the container");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("not managed"), "stderr: {stderr}");
        assert!(
            !requested(&engine, ExpectedRequest::STOP_ANY),
            "an unmanaged container must not be stopped"
        );
    }
}

#[test]
fn run_completes_a_host_mount_session_and_tears_down() {
    let (engine, output, _workspace, _config_dir) = run_host_mount_session(0);

    assert!(
        output.status.success(),
        "run must succeed: {output:?}, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("owner/name"),
        "missing repository: {stdout}"
    );
    assert!(
        stdout.contains("fake agent output"),
        "agent output should reach stdout: {stdout}"
    );
    assert!(requested(&engine, ExpectedRequest::CREATE_CONTAINER));
    assert!(requested(&engine, ExpectedRequest::START_RUN));
    assert!(requested(&engine, ExpectedRequest::CREATE_EXEC));
    assert!(requested(&engine, ExpectedRequest::START_EXEC));
    assert!(requested(&engine, ExpectedRequest::INSPECT_EXEC));
    assert!(requested(&engine, ExpectedRequest::STOP_RUN));
    assert!(requested(&engine, ExpectedRequest::REMOVE_RUN));
}

#[test]
fn run_propagates_a_non_zero_agent_exit_code() {
    let (engine, output, _workspace, _config_dir) = run_host_mount_session(42);

    assert_eq!(
        output.status.code(),
        Some(42),
        "run should exit with the agent's code: {output:?}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("fake agent output"),
        "agent output should reach stdout: {stdout}"
    );
    assert!(requested(&engine, ExpectedRequest::STOP_RUN));
    assert!(requested(&engine, ExpectedRequest::REMOVE_RUN));
}

#[rstest]
#[case::unmanaged(DaemonRefusal::Unmanaged)]
#[case::missing_mount(DaemonRefusal::MissingMount)]
fn token_daemon_refuses_unusable_targets(#[case] refusal: DaemonRefusal) {
    let config_dir = tempfile::tempdir().expect("config temp dir should be created");
    let config_path = write_token_daemon_config(&config_dir);
    let mut engine_config = FakeEngineConfig::new();
    engine_config
        .inspections
        .insert(String::from(CTR_DAEMON.text()), refusal.inspect_response());
    let engine =
        fake_engine_helpers::FakeEngine::start(engine_config).expect("fake engine should start");

    let output = fake_engine_helpers::scenario::run_cli(
        &engine,
        Some(config_path.as_path()),
        CliCommand::TokenDaemon(CTR_DAEMON),
    );

    assert!(
        !output.status.success(),
        "token daemon must refuse the target"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(refusal.expected_error()),
        "stderr should mention {}: {stderr}",
        refusal.expected_error()
    );
    assert!(requested(&engine, ExpectedRequest::INSPECT_DAEMON));
}
