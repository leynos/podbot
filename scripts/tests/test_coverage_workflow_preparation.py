"""Contracts for required nested preparation ahead of the coverage action."""

from __future__ import annotations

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
INSTALL_TOOL_ACTION: typ.Final = "leynos/shared-actions/.github/actions/install-tool"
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
    assert inputs.get("features") == "${{ env.COVERAGE_FEATURES }}"
    assert inputs.get("with-default-features") == (
        "${{ env.COVERAGE_WITH_DEFAULT_FEATURES }}"
    )
    assert inputs.get("use-cargo-nextest") == "${{ env.COVERAGE_USE_CARGO_NEXTEST }}"

    document = parse_workflow(workflow, workflow_texts[workflow])
    jobs = of_type(document.get("jobs"), dict)
    env = of_type(of_type(jobs.get(job), dict).get("env"), dict)
    assert env.get("COVERAGE_FEATURES") == COVERAGE_FEATURES
    assert (
        env.get("COVERAGE_WITH_DEFAULT_FEATURES")
        == str(COVERAGE_WITH_DEFAULT_FEATURES).lower()
    )
    assert (
        env.get("COVERAGE_USE_CARGO_NEXTEST") == str(COVERAGE_USE_CARGO_NEXTEST).lower()
    )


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
    assert inputs.get("tool") == "cargo-llvm-cov"
    assert inputs.get("version") == CARGO_LLVM_COV_VERSION
    assert install_indices[0] < preparation_index, (
        f"{workflow}: install cargo-llvm-cov before preparation invokes it"
    )
    references = [
        reference
        for reference in shared_actions_references({workflow: workflow_texts[workflow]})
        if reference.path == INSTALL_TOOL_ACTION
    ]
    assert len(references) == 1
    assert references[0].ref == "0eabb6bc07148981de5da395e30cd78d83f5c7c2"


def test_coverage_lanes_install_the_msrv_and_prefetch_locked_dependencies(
    workflow_texts: dict[str, str],
) -> None:
    """Both lanes provision the UI toolchain and prefetch before preparation."""
    ci_steps = _job_steps("ci.yml", "build-test", workflow_texts)
    ci_preparation = _coverage_step_index(ci_steps) - 1
    ci_msrv = [
        index
        for index, step in enumerate(ci_steps)
        if "rustup toolchain install" in str(step.get("run", ""))
    ]
    assert ci_msrv, "ci.yml build-test must install the manifest MSRV toolchain"
    assert ci_msrv[0] < ci_preparation
    main_steps = _job_steps(*CACHE_WRITER_JOB, workflow_texts)
    main_preparation = _coverage_step_index(main_steps) - 1
    main_msrv = [
        index
        for index, step in enumerate(main_steps)
        if "rustup toolchain install" in str(step.get("run", ""))
    ]
    assert main_msrv, "coverage-main.yml must install the manifest MSRV toolchain"
    assert main_msrv[0] < main_preparation
    for workflow, steps, preparation in (
        ("ci.yml", ci_steps, ci_preparation),
        ("coverage-main.yml", main_steps, main_preparation),
    ):
        fetches = [
            index
            for index, step in enumerate(steps)
            if str(step.get("run", "")).strip() == "cargo fetch --locked"
        ]
        assert fetches, f"{workflow}: locked dependencies must be prefetched"
        assert fetches[0] < preparation, (
            f"{workflow}: cargo fetch --locked must precede coverage preparation"
        )
    ci_contracts = [
        index
        for index, step in enumerate(ci_steps)
        if str(step.get("run", "")).strip() == "make workflow-contracts"
    ]
    assert ci_contracts, "ci.yml must run the workflow contracts"
    ci_fetches = [
        index
        for index, step in enumerate(ci_steps)
        if str(step.get("run", "")).strip() == "cargo fetch --locked"
    ]
    assert ci_fetches[0] < ci_contracts[0], (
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
    assert uv[0] < preparation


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
    assert warm_step.get("id") == "warm-cache"
    assert warm_step.get("continue-on-error") is True
    assert warm_step.get("timeout-minutes") == 135
    status = steps[warm_index + 1]
    assert status.get("name") == "Report cache-seeding status"
    assert status.get("if") == (
        "always() && steps.setup-rust.outputs.sccache-status != 'fallback'"
    )
    assert "incomplete cache seeding" in str(status.get("run", ""))
