//! BDD scenario wiring for ACP capability masking tests.
//!
//! Holds the `rstest-bdd` step definitions and scenario entry points bound to
//! `tests/features/acp_capability_masking.feature`. Each scenario builds
//! `ExecSessionOptions` (with `CapabilityPolicy::MaskOnly` or default options),
//! drives the session through `run_session_with_options` from
//! `acp_test_support`, and asserts the exact bytes written to container stdin
//! against `CapturedSessionIo`.

use rstest_bdd::Slot;
use rstest_bdd_macros::{ScenarioState, given, scenario, then, when};

use crate::engine::connection::exec::acp_test_support::{
    CapturedSessionIo, run_session_with_options,
};
use crate::engine::connection::exec::session::{CapabilityPolicy, ExecSessionOptions};

use super::{
    initialize_without_blocked_capabilities, malformed_initialize_bytes,
    masked_initialize_with_follow_up,
};

type StepResult<T> = Result<T, String>;

const BDD_CONTAINER_ID: &str = "acp-masking-bdd";

#[derive(Default, ScenarioState)]
struct AcpMaskingState {
    host_stdin: Slot<Vec<u8>>,
    expected_container_stdin: Slot<Vec<u8>>,
    actual_container_stdin: Slot<Vec<u8>>,
    succeeded: Slot<bool>,
}

#[rstest::fixture]
fn acp_masking_state() -> AcpMaskingState {
    AcpMaskingState::default()
}

/// Configures a blocked initialize and follow-up input, expecting either the
/// masked bytes or the unchanged input depending on the session options.
fn set_blocked_initialize_state(
    acp_masking_state: &AcpMaskingState,
    keep_expected_unchanged: bool,
) -> StepResult<()> {
    let (host_stdin_bytes, masked) = masked_initialize_with_follow_up()
        .map_err(|err| format!("initialize frames should serialize: {err}"))?;
    let expected = if keep_expected_unchanged {
        host_stdin_bytes.clone()
    } else {
        masked
    };
    acp_masking_state.host_stdin.set(host_stdin_bytes);
    acp_masking_state.expected_container_stdin.set(expected);
    Ok(())
}

#[given(
    "ACP stdin contains an initialize request with blocked capabilities and a follow-up request"
)]
fn acp_stdin_contains_blocked_initialize_and_follow_up(
    acp_masking_state: &AcpMaskingState,
) -> StepResult<()> {
    set_blocked_initialize_state(acp_masking_state, false)
}

#[given(
    "ACP stdin contains a blocked initialize request with a follow-up request expected unchanged"
)]
fn acp_stdin_contains_blocked_initialize_expected_unchanged(
    acp_masking_state: &AcpMaskingState,
) -> StepResult<()> {
    set_blocked_initialize_state(acp_masking_state, true)
}

#[given("ACP stdin contains malformed initialize bytes")]
fn acp_stdin_contains_malformed_initialize(acp_masking_state: &AcpMaskingState) {
    let malformed = malformed_initialize_bytes();
    acp_masking_state.host_stdin.set(malformed.clone());
    acp_masking_state.expected_container_stdin.set(malformed);
}

#[given("ACP stdin contains initialize without blocked capabilities")]
fn acp_stdin_contains_safe_initialize(acp_masking_state: &AcpMaskingState) -> StepResult<()> {
    let initialize = initialize_without_blocked_capabilities()
        .map_err(|err| format!("initialize frame should serialize: {err}"))?;
    acp_masking_state.host_stdin.set(initialize.clone());
    acp_masking_state.expected_container_stdin.set(initialize);
    Ok(())
}

fn run_session_step(
    acp_masking_state: &AcpMaskingState,
    options: ExecSessionOptions,
) -> StepResult<()> {
    let host_stdin_bytes = acp_masking_state
        .host_stdin
        .get()
        .ok_or_else(|| String::from("host stdin should be configured"))?;
    let CapturedSessionIo {
        container_stdin, ..
    } = run_session_with_options(BDD_CONTAINER_ID, options, &host_stdin_bytes, &[])
        .map_err(|err| format!("protocol session failed: {err}"))?;
    acp_masking_state
        .actual_container_stdin
        .set(container_stdin);
    acp_masking_state.succeeded.set(true);
    Ok(())
}

#[when("the protocol session runs with ACP initialize rewriting enabled")]
fn protocol_session_runs_with_acp_rewriting(acp_masking_state: &AcpMaskingState) -> StepResult<()> {
    let options = ExecSessionOptions::new().with_capability_policy(CapabilityPolicy::MaskOnly);
    run_session_step(acp_masking_state, options)
}

#[when("the protocol session runs with default options")]
fn protocol_session_runs_with_default_options(
    acp_masking_state: &AcpMaskingState,
) -> StepResult<()> {
    run_session_step(acp_masking_state, ExecSessionOptions::new())
}

#[then("the protocol session succeeds")]
fn protocol_session_succeeds(acp_masking_state: &AcpMaskingState) -> StepResult<()> {
    if acp_masking_state.succeeded.get() == Some(true) {
        Ok(())
    } else {
        Err(String::from("expected the protocol session to succeed"))
    }
}

#[then("the container stdin matches the expected bytes")]
fn container_stdin_matches_expected(acp_masking_state: &AcpMaskingState) -> StepResult<()> {
    let actual = acp_masking_state
        .actual_container_stdin
        .get()
        .ok_or_else(|| String::from("container stdin bytes should be recorded"))?;
    let expected = acp_masking_state
        .expected_container_stdin
        .get()
        .ok_or_else(|| String::from("expected bytes should be recorded"))?;

    if actual == expected {
        Ok(())
    } else {
        Err(format!("expected {expected:?}, got {actual:?}"))
    }
}

#[scenario(
    path = "tests/features/acp_capability_masking.feature",
    name = "ACP initialize masks blocked capabilities before forwarding"
)]
fn acp_initialize_masks_blocked_capabilities(acp_masking_state: AcpMaskingState) {
    let _ = acp_masking_state;
}

#[scenario(
    path = "tests/features/acp_capability_masking.feature",
    name = "Malformed ACP initialize is forwarded unchanged"
)]
fn malformed_acp_initialize_is_forwarded_unchanged(acp_masking_state: AcpMaskingState) {
    let _ = acp_masking_state;
}

#[scenario(
    path = "tests/features/acp_capability_masking.feature",
    name = "ACP initialize without blocked capabilities stays unchanged"
)]
fn acp_initialize_without_blocked_capabilities_stays_unchanged(acp_masking_state: AcpMaskingState) {
    let _ = acp_masking_state;
}

#[scenario(
    path = "tests/features/acp_capability_masking.feature",
    name = "Default session options forward blocked initialize unchanged"
)]
fn default_session_options_forward_blocked_initialize_unchanged(
    acp_masking_state: AcpMaskingState,
) {
    let _ = acp_masking_state;
}
