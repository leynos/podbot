"""Contracts for required nested preparation ahead of the coverage action."""

from __future__ import annotations

import re
import typing as typ

import pytest
from coverage_environment import (
    CARGO_LLVM_COV_VERSION,
    COVERAGE_FEATURES,
    COVERAGE_USE_CARGO_NEXTEST,
    COVERAGE_WITH_DEFAULT_FEATURES,
)
from workflow_contracts import (
    of_type,
    parse as parse_workflow,
    shared_actions_references,
)
from workflow_coverage import COVERAGE_ACTION

PREPARATION_COMMAND: typ.Final = "make prepare-coverage-nested"
SHARED_ACTIONS_PREFIX: typ.Final = "leynos/shared-actions/"
INSTALL_TOOL_ACTION: typ.Final = f"{SHARED_ACTIONS_PREFIX}.github/actions/install-tool"
#: Revision of leynos/shared-actions pinned by both coverage workflows.
SHARED_ACTIONS_PIN: typ.Final = "0eabb6bc07148981de5da395e30cd78d83f5c7c2"
WORKFLOW_JOBS: typ.Final = (
    ("ci.yml", "build-test"),
    ("coverage-main.yml", "coverage-upload"),
)
CACHE_WRITER_JOB: typ.Final = ("coverage-main.yml", "coverage-upload")


def _job_steps(
    workflow: str, job: str, workflow_texts: dict[str, str]
) -> list[dict[str, object]]:
    """Return one job's step mappings in workflow order."""
    document = parse_workflow(workflow, workflow_texts[workflow])
    jobs = of_type(document.get("jobs"), dict)
    job_map = of_type(jobs.get(job), dict)
    return [of_type(step, dict) for step in of_type(job_map.get("steps"), list)]


def _coverage_step_index(steps: list[dict[str, object]]) -> int:
    """Return the position of the shared coverage invocation."""
    matches = [
        index
        for index, step in enumerate(steps)
        if str(step.get("uses", "")).partition("@")[0] == COVERAGE_ACTION
    ]
    assert len(matches) == 1, "exactly one shared coverage step is expected"
    return matches[0]


def _run_step_indices(steps: list[dict[str, object]], command: str) -> list[int]:
    """Return the indices of steps whose exact shell command is *command*."""
    return [
        index
        for index, step in enumerate(steps)
        if str(step.get("run", "")).strip() == command
    ]


@pytest.mark.parametrize(("workflow", "job"), WORKFLOW_JOBS)
def test_preparation_is_a_required_unguarded_step_immediately_before_coverage(
    workflow: str,
    job: str,
    workflow_texts: dict[str, str],
) -> None:
    """Coverage preparation must complete before the timed action can start."""
    steps = _job_steps(workflow, job, workflow_texts)
    coverage_index = _coverage_step_index(steps)
    preparation_index = coverage_index - 1
    assert preparation_index >= 0, f"{workflow} has no step before coverage"
    preparation = steps[preparation_index]
    assert str(preparation.get("run", "")).strip() == PREPARATION_COMMAND, (
        f"{workflow}: the step immediately before coverage must run "
        f"{PREPARATION_COMMAND!r}, found {preparation.get('run')!r}"
    )
    assert "if" not in preparation, (
        f"{workflow}: required preparation must not be guarded by an if:"
    )
    assert "continue-on-error" not in preparation, (
        f"{workflow}: required preparation failure must stop the timed coverage"
    )


@pytest.mark.parametrize(("workflow", "job"), WORKFLOW_JOBS)
def test_coverage_feature_inputs_match_the_preparation_single_source(
    workflow: str,
    job: str,
    workflow_texts: dict[str, str],
) -> None:
    """The action and preparation read the same workflow feature inputs."""
    steps = _job_steps(workflow, job, workflow_texts)
    coverage = steps[_coverage_step_index(steps)]
    inputs = of_type(coverage.get("with"), dict)
    assert inputs.get("features") == "${{ env.COVERAGE_FEATURES }}", (
        "the coverage action must read the shared feature input"
    )
    assert inputs.get("with-default-features") == (
        "${{ env.COVERAGE_WITH_DEFAULT_FEATURES }}"
    ), "the coverage action must read the shared default-feature input"
    assert inputs.get("use-cargo-nextest") == "${{ env.COVERAGE_USE_CARGO_NEXTEST }}", (
        "the coverage action must read the shared nextest input"
    )

    document = parse_workflow(workflow, workflow_texts[workflow])
    jobs = of_type(document.get("jobs"), dict)
    env = of_type(of_type(jobs.get(job), dict).get("env"), dict)
    assert env.get("COVERAGE_FEATURES") == COVERAGE_FEATURES, (
        "the workflow feature input must match the preparation source"
    )
    assert (
        env.get("COVERAGE_WITH_DEFAULT_FEATURES")
        == str(COVERAGE_WITH_DEFAULT_FEATURES).lower()
    ), "the workflow default-feature input must match the preparation source"
    assert (
        env.get("COVERAGE_USE_CARGO_NEXTEST") == str(COVERAGE_USE_CARGO_NEXTEST).lower()
    ), "the workflow nextest input must match the preparation source"


@pytest.mark.parametrize(("workflow", "job"), WORKFLOW_JOBS)
def test_each_coverage_lane_installs_the_pinned_llvm_cov_tool_before_preparing(
    workflow: str,
    job: str,
    workflow_texts: dict[str, str],
) -> None:
    """Preparation needs the same cargo-llvm-cov version the action installs."""
    steps = _job_steps(workflow, job, workflow_texts)
    preparation_index = _coverage_step_index(steps) - 1
    install_indices = [
        index
        for index, step in enumerate(steps)
        if str(step.get("uses", "")).partition("@")[0] == INSTALL_TOOL_ACTION
    ]
    assert len(install_indices) == 1, (
        f"{workflow}: expected one {INSTALL_TOOL_ACTION} step"
    )
    install = steps[install_indices[0]]
    inputs = of_type(install.get("with"), dict)
    assert inputs.get("tool") == "cargo-llvm-cov", (
        "the shared install step must install cargo-llvm-cov"
    )
    assert inputs.get("version") == CARGO_LLVM_COV_VERSION, (
        "the installed cargo-llvm-cov version must match preparation"
    )
    assert install_indices[0] < preparation_index, (
        f"{workflow}: install cargo-llvm-cov before preparation invokes it"
    )
    references = [
        reference
        for reference in shared_actions_references({workflow: workflow_texts[workflow]})
        if reference.path == INSTALL_TOOL_ACTION
    ]
    assert len(references) == 1, (
        "the workflow must reference the shared install-tool action once"
    )
    assert references[0].ref == SHARED_ACTIONS_PIN, (
        "both workflows must pin the reviewed shared-actions revision"
    )
    assert re.fullmatch(r"[0-9a-f]{40}", references[0].ref), (
        "the shared action reference must be a full commit SHA"
    )


@pytest.mark.parametrize(("workflow", "job"), WORKFLOW_JOBS)
def test_locked_dependencies_are_prefetched_before_preparation(
    workflow: str,
    job: str,
    workflow_texts: dict[str, str],
) -> None:
    """Each lane fetches the locked workspace before nested preparation."""
    steps = _job_steps(workflow, job, workflow_texts)
    preparation = _coverage_step_index(steps) - 1
    fetches = _run_step_indices(steps, "cargo fetch --locked")
    assert fetches, f"{workflow}: locked dependencies must be prefetched"
    assert fetches[0] < preparation, (
        f"{workflow}: cargo fetch --locked must precede coverage preparation"
    )


def test_ci_fetches_locked_dependencies_before_workflow_contracts(
    workflow_texts: dict[str, str],
) -> None:
    """The real nested-Cargo reuse test needs fetched locked dependencies."""
    steps = _job_steps("ci.yml", "build-test", workflow_texts)
    fetches = _run_step_indices(steps, "cargo fetch --locked")
    contracts = _run_step_indices(steps, "make workflow-contracts")
    assert fetches, "ci.yml build-test must prefetch locked dependencies"
    assert contracts, "ci.yml build-test must run the workflow contracts"
    assert fetches[0] < contracts[0], (
        "the real nested-Cargo reuse test needs fetched locked dependencies"
    )


def test_coverage_main_sets_up_uv_before_preparation(
    workflow_texts: dict[str, str],
) -> None:
    """coverage-main invokes uv for preparation before the action sets it up."""
    steps = _job_steps(*CACHE_WRITER_JOB, workflow_texts)
    preparation = _coverage_step_index(steps) - 1
    uv = [
        index
        for index, step in enumerate(steps)
        if "setup-uv" in str(step.get("uses", ""))
    ]
    assert uv, "coverage-main.yml must set up uv for make prepare-coverage-nested"
    assert uv[0] < preparation, (
        "coverage-main.yml must set up uv before nested preparation runs"
    )


def test_cache_writer_timeout_and_incomplete_seeding_status_are_explicit(
    workflow_texts: dict[str, str],
) -> None:
    """The optional cache writer is bounded and reports incomplete seeding."""
    steps = _job_steps(*CACHE_WRITER_JOB, workflow_texts)
    warm = [
        (index, step)
        for index, step in enumerate(steps)
        if str(step.get("run", "")).strip() == "make warm-cache"
    ]
    assert len(warm) == 1, "one best-effort cache writer step is expected"
    warm_index, warm_step = warm[0]
    assert warm_step.get("id") == "warm-cache", (
        "the optional cache writer must have a stable step identifier"
    )
    assert warm_step.get("continue-on-error") is True, (
        "initial cache seeding must not fail the lane"
    )
    assert warm_step.get("timeout-minutes") == 135, (
        "cache seeding must stay bounded below the job deadline"
    )
    status = steps[warm_index + 1]
    assert status.get("name") == "Report cache-seeding status", (
        "the cache writer must end with an explicit status step"
    )
    assert status.get("if") == (
        "always() && steps.setup-rust.outputs.sccache-status != 'fallback'"
    ), "the status step must describe only the intended cache-writer path"
    assert "incomplete cache seeding" in str(status.get("run", "")), (
        "the status step must explain incomplete cache seeding"
    )
