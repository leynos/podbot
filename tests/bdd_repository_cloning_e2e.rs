//! End-to-end behavioural tests for repository cloning.
//!
//! Each scenario's first step re-runs the current libtest case in an isolated
//! child process with `DOCKER_HOST` supplied through `Command::env`, then skips
//! the parent case; the child observes the inherited variable when
//! `testcontainers` constructs its client. No test process mutates its own
//! environment.
//!
//! Scenarios drive `clone_repository_into_workspace` against a real Bollard
//! exec client connected to a container started by `testcontainers`, so the
//! production exec seam is exercised against a live container engine rather
//! than a mock. These tests are complementary to the contract-level scenarios
//! in `bdd_repository_cloning.rs`; see `docs/developers-guide.md` §16.1.

mod bdd_repository_cloning_e2e_helpers;
#[path = "test_utils/docker_socket.rs"]
mod docker_socket;

pub use bdd_repository_cloning_e2e_helpers::{
    RepositoryCloningE2eState, repository_cloning_e2e_state,
};
use rstest_bdd_macros::scenario;

#[scenario(
    path = "tests/features/repository_cloning_e2e.feature",
    name = "Repository clone succeeds against a real container"
)]
fn repository_clone_succeeds_against_a_real_container(
    repository_cloning_e2e_state: RepositoryCloningE2eState,
) {
    let _ = repository_cloning_e2e_state;
}

#[scenario(
    path = "tests/features/repository_cloning_e2e.feature",
    name = "Clone exec failure is reported against a real container"
)]
fn clone_exec_failure_is_reported_against_a_real_container(
    repository_cloning_e2e_state: RepositoryCloningE2eState,
) {
    let _ = repository_cloning_e2e_state;
}
