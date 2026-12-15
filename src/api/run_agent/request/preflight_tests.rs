//! Preflight and environment tests for run-plan construction.
//!
//! These cases cover the checks that run before any engine or GitHub work:
//! remote-engine refusal and agent-mode validation. They live apart from the
//! plan-construction tests so each module stays within the line limit.

use camino::Utf8Path;
use rstest::rstest;

use super::tests::{clone_config, host_mount_config};
use super::{agent_command, is_remote_engine, reject_remote_clone_engine};
use crate::config::{AgentMode, AppConfig};
use crate::error::{ConfigError, PodbotError};

#[rstest]
#[case::unix_socket("unix:///run/user/1000/podman/podman.sock", false)]
#[case::tcp("tcp://docker.example.com:2375", true)]
#[case::http("http://docker.example.com:2375", true)]
#[case::https("https://docker.example.com:2376", true)]
#[case::bare_path("/var/run/docker.sock", false)]
fn remote_engines_are_recognised(#[case] endpoint: &str, #[case] expected: bool) {
    assert_eq!(is_remote_engine(endpoint), expected);
}

#[rstest]
fn a_clone_run_on_a_remote_engine_is_refused() {
    let config = clone_config("podbot-sandbox:latest");

    let result = reject_remote_clone_engine(&config, "tcp://docker.example.com:2375");

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::InvalidValue { ref field, .. }))
                if field == "workspace.source"
        ),
        "a remote clone engine must be refused, got {result:?}"
    );
}

#[rstest]
fn a_host_mount_run_on_a_remote_engine_is_allowed() {
    let config = host_mount_config(Utf8Path::new("/srv/work"));

    reject_remote_clone_engine(&config, "tcp://docker.example.com:2375")
        .expect("host mounts do not need the host token store");
}

#[rstest]
fn a_clone_run_on_a_local_engine_is_allowed() {
    let config = clone_config("podbot-sandbox:latest");

    reject_remote_clone_engine(&config, "unix:///run/user/1000/podman/podman.sock")
        .expect("a local engine can mount the token store");
}

#[rstest]
fn an_invalid_agent_mode_is_rejected_before_any_engine_work() {
    let mut config = AppConfig::default();
    config.agent.mode = AgentMode::Acp;

    let result = agent_command(&config);

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::InvalidValue { ref field, .. }))
                if field == "agent.mode"
        ),
        "an unsupported mode must fail preflight, got {result:?}"
    );
}
