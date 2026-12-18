//! Assertion helpers for library boundary behavioural tests.
//!
//! Provides `then` step definitions that verify configuration loading
//! outcomes, exec orchestration results, error type matching, and stub
//! function return values across the library API surface.

use podbot::api::CommandOutcome;
use podbot::error::{ContainerError, PodbotError};
use rstest_bdd_macros::then;

use super::StepResult;
use super::state::{ConfigResult, LibraryBoundaryState, LibraryResult};

#[then("a valid AppConfig is returned")]
fn config_is_valid(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let result = library_boundary_state
        .config_result
        .get()
        .ok_or_else(|| String::from("config_result should be set"))?;

    match result {
        ConfigResult::Ok(_) => Ok(()),
        ConfigResult::Err(err) => Err(format!("expected valid AppConfig, got error: {err:?}")),
    }
}

#[then("the engine socket matches the override value")]
fn engine_socket_matches(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let result = library_boundary_state
        .config_result
        .get()
        .ok_or_else(|| String::from("config_result should be set"))?;

    let expected = library_boundary_state
        .engine_socket_override
        .get()
        .ok_or_else(|| String::from("engine_socket_override should be set"))?;

    match result {
        ConfigResult::Ok(config) => {
            let actual = config
                .engine_socket
                .as_deref()
                .ok_or_else(|| String::from("engine_socket should be set in config"))?;
            if actual == expected {
                Ok(())
            } else {
                Err(format!(
                    "expected engine_socket '{expected}', got '{actual}'"
                ))
            }
        }
        ConfigResult::Err(err) => Err(format!("expected valid config, got error: {err:?}")),
    }
}

#[then("the outcome is success")]
fn outcome_is_success(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let result = library_boundary_state
        .exec_result
        .get()
        .ok_or_else(|| String::from("exec_result should be set"))?;

    match result {
        LibraryResult::Ok(CommandOutcome::Success) => Ok(()),
        LibraryResult::Ok(CommandOutcome::CommandExit { code }) => Err(format!(
            "expected Success, got CommandExit {{ code: {code} }}"
        )),
        LibraryResult::Err(err) => Err(format!("expected Success, got error: {err:?}")),
    }
}

#[then("the error is a ContainerError variant")]
fn error_is_container_error(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let result = library_boundary_state
        .exec_result
        .get()
        .ok_or_else(|| String::from("exec_result should be set"))?;

    match result {
        LibraryResult::Err(err)
            if matches!(
                err.as_ref(),
                PodbotError::Container(ContainerError::ExecFailed { container_id, .. })
                    if container_id == "lib-sandbox"
            ) =>
        {
            Ok(())
        }
        LibraryResult::Err(err) => Err(format!(
            "expected PodbotError::Container(ContainerError::ExecFailed {{ container_id: \"lib-sandbox\", .. }}), got: {err:?}"
        )),
        LibraryResult::Ok(outcome) => Err(format!("expected ContainerError, got Ok({outcome:?})")),
    }
}

#[then("both outcomes are success")]
fn both_outcomes_are_success(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let results = library_boundary_state
        .repeated_exec_results
        .get()
        .ok_or_else(|| String::from("repeated_exec_results should be set"))?;

    let expected_count = 2;
    if results.len() != expected_count {
        return Err(format!(
            "expected {expected_count} repeated exec results, got {}",
            results.len()
        ));
    }

    for (index, result) in results.iter().enumerate() {
        match result {
            LibraryResult::Ok(CommandOutcome::Success) => {}
            LibraryResult::Ok(CommandOutcome::CommandExit { code }) => {
                return Err(format!(
                    "repeated exec {index} returned CommandExit {{ code: {code} }}"
                ));
            }
            LibraryResult::Err(err) => {
                return Err(format!("repeated exec {index} returned error: {err:?}"));
            }
        }
    }
    Ok(())
}

#[then("all outcomes are success")]
fn all_stubs_succeed(library_boundary_state: &LibraryBoundaryState) -> StepResult<()> {
    let outcomes = library_boundary_state
        .stub_outcomes
        .get()
        .ok_or_else(|| String::from("stub_outcomes should be set"))?;

    const EXPECTED_STUB_COUNT: usize = 4;
    if outcomes.results.len() != EXPECTED_STUB_COUNT {
        return Err(format!(
            "expected {EXPECTED_STUB_COUNT} stub outcomes but found {}",
            outcomes.results.len()
        ));
    }

    for (i, result) in outcomes.results.iter().enumerate() {
        match result {
            LibraryResult::Ok(CommandOutcome::Success) => {}
            LibraryResult::Ok(CommandOutcome::CommandExit { code }) => {
                return Err(format!("stub {i} returned CommandExit {{ code: {code} }}"));
            }
            LibraryResult::Err(err) => {
                return Err(format!("stub {i} returned error: {err:?}"));
            }
        }
    }
    Ok(())
}
