"""Exactly what the readers find in this repository's own workflows.

Every contract elsewhere asserts over what a reader returns, and checks
only that the result is not empty. A reader that dropped one workflow, one
job-level `uses:`, or one coverage step would still return something, and
every rule over its result would pass while that entry went unguarded.
So the inventory is asserted exactly here, entry by entry.

Changing a workflow in a way that adds or removes an entry fails this
module deliberately. Update the expected inventory in the same commit,
which is the point: the reader's coverage is then a reviewed fact rather
than an assumption.
"""

from __future__ import annotations

import typing as typ

from workflow_contracts import parse, shared_actions_references
from workflow_coverage import cache_reports, coverage_jobs
from workflow_placement import (
    line_break_fault,
    runs_on_declarations,
    selected_runner,
)

#: Every shared-actions reference, as workflow and action or workflow name.
#: The last is a job-level reusable-workflow call, which a reader of steps
#: alone would miss.
SHARED_ACTIONS: typ.Final[list[tuple[str, str]]] = [
    ("audit.yml", "setup-rust"),
    ("ci.yml", "setup-rust"),
    ("ci.yml", "install-mdtablefix"),
    ("ci.yml", "install-whitaker"),
    ("ci.yml", "install-yaml-lint"),
    ("ci.yml", "generate-coverage"),
    ("ci.yml", "install-nixie"),
    ("coverage-main.yml", "setup-rust"),
    ("coverage-main.yml", "generate-coverage"),
    ("coverage-main.yml", "upload-codescene-coverage"),
    ("coverage-main.yml", "install-whitaker"),
    ("dependabot-automerge.yml", "dependabot-automerge.yml"),
]

#: The guard of every cache report call: always(), because the fallback
#: exception lives inside the readers action.
REPORT_GUARD: typ.Final = "always()"

#: Every coverage step, as workflow and job.
COVERAGE_JOBS: typ.Final[list[tuple[str, str]]] = [
    ("ci.yml", "build-test"),
    ("coverage-main.yml", "coverage-upload"),
]

#: Every runner declaration, as workflow, job and value.
RUNNERS: typ.Final[list[tuple[str, str, object]]] = [
    ("audit.yml", "audit", "ubuntu-latest"),
    (
        "ci.yml",
        "build-test",
        "${{ (github.event.pull_request.head.repo.fork "
        "|| github.event.pull_request.user.login == 'dependabot[bot]') "
        "&& 'ubuntu-latest' || 'ubicloud-standard-4' }}",
    ),
    # Hosted on purpose: one `cargo check` on a minimal toolchain.
    ("ci.yml", "msrv", "ubuntu-latest"),
    (
        "coverage-main.yml",
        "coverage-upload",
        "${{ (github.event.pull_request.head.repo.fork "
        "|| github.event.pull_request.user.login == 'dependabot[bot]') "
        "&& 'ubuntu-latest' || 'ubicloud-standard-2' }}",
    ),
    # Hosted on purpose: about a minute of shell with nothing to compile.
    ("sccache-readers-e2e.yml", "readers", "ubuntu-latest"),
]

#: Every job whose runner can be an Ubicloud one, with the ceiling it
#: states in minutes.
CEILINGS: typ.Final[list[tuple[str, str, object]]] = [
    ("ci.yml", "build-test", 55),
    ("coverage-main.yml", "coverage-upload", 45),
]


def test_every_shared_actions_reference_is_found(
    workflow_texts: dict[str, str],
) -> None:
    """All twelve, including the job-level reusable-workflow call."""
    found = [
        (reference.workflow, reference.path.rsplit("/", 1)[-1])
        for reference in shared_actions_references(workflow_texts)
    ]
    assert found == SHARED_ACTIONS


def test_a_job_level_reusable_workflow_call_is_found() -> None:
    """Driven over a constructed call, so the job scope is proved to be read.

    The real inventory above would also fail if the call were dropped, but
    only while this repository keeps one; this case keeps the reader honest
    after that.
    """
    text = (
        "jobs:\n  call:\n    uses: leynos/shared-actions/.github/workflows/x.yml@abc\n"
    )
    found = shared_actions_references({"auto.yml": text})
    assert [(r.workflow, r.path, r.ref) for r in found] == [
        ("auto.yml", "leynos/shared-actions/.github/workflows/x.yml", "abc")
    ]


def test_every_coverage_step_is_found_with_its_watchdog(
    workflow_texts: dict[str, str],
) -> None:
    """Both coverage jobs, each with the budget it states."""
    found = [(workflow, job) for workflow, job, _ in coverage_jobs(workflow_texts)]
    assert found == COVERAGE_JOBS


def test_every_coverage_step_has_its_cache_report_found(
    workflow_texts: dict[str, str],
) -> None:
    """One report row per coverage step, each unguarded at the job."""
    found = [
        (report.workflow, report.job, report.guard, report.job_guard)
        for report in cache_reports(workflow_texts)
    ]
    assert found == [
        (workflow, job, REPORT_GUARD, None) for workflow, job in COVERAGE_JOBS
    ]


def _unfolded(raw: str) -> str:
    """Return a declaration's source with its `>-` header and folding removed."""
    body = raw.removeprefix(">-\n")
    return " ".join(body.split())


def test_every_runner_declaration_is_found_raw_and_parsed(
    workflow_texts: dict[str, str],
) -> None:
    """Each declaration's source text is kept beside its parsed value.

    A single-line declaration reads the same both ways. A folded scalar
    written correctly differs only by its `>-` header and its folding
    whitespace, so unfolding the raw text must give the value; the case
    below is where a misplaced continuation makes them differ for real.
    """
    declarations = runs_on_declarations(workflow_texts)
    assert [(d.workflow, d.job, d.value) for d in declarations] == RUNNERS
    assert [_unfolded(d.raw) for d in declarations] == [
        value for _, _, value in RUNNERS
    ]


def test_the_raw_declaration_keeps_a_folded_scalar_as_written() -> None:
    """The raw text is the source, line break and indent included."""
    text = (
        "jobs:\n  build:\n    runs-on: >-\n"
        "      ${{ github.event.pull_request.head.repo.fork\n"
        "        && 'ubuntu-latest' || 'ubicloud' }}\n"
        "    steps: []\n"
    )
    (declaration,) = runs_on_declarations({"ci.yml": text})
    assert declaration.raw == (
        ">-\n      ${{ github.event.pull_request.head.repo.fork\n"
        "        && 'ubuntu-latest' || 'ubicloud' }}\n"
    )
    assert line_break_fault(declaration.value) is not None


def test_no_runner_placement_carries_a_line_break(
    workflow_texts: dict[str, str],
) -> None:
    """The real files, asserted against the rule driven below."""
    declarations = runs_on_declarations(workflow_texts)

    assert declarations, "no job declares runs-on; the reader is broken"
    for declaration in declarations:
        fault = line_break_fault(declaration.value)
        assert fault is None, (
            f"{declaration.workflow}:{declaration.job} has a runs-on carrying "
            f"a line break, which GitHub evaluates as written. The value "
            f"parsed as {fault!r}, from:\n{declaration.raw}"
        )


def test_every_ubicloud_job_states_its_own_ceiling(
    workflow_texts: dict[str, str],
) -> None:
    """A job that can land on Ubicloud declares `timeout-minutes`.

    An Ubicloud runner is a self-hosted just-in-time runner, so GitHub's
    six-hour cap for hosted jobs does not apply, and a hung job would hold a
    billable runner for days. The inventory is exact, so a new Ubicloud job
    without a ceiling, or a ceiling removed, fails here.
    """
    found = [
        (workflow, job_name, job.get("timeout-minutes"))
        for workflow, text in sorted(workflow_texts.items())
        for job_name, job in (parse(workflow, text).get("jobs") or {}).items()
        if isinstance(job, dict) and "ubicloud" in str(job.get("runs-on", ""))
    ]
    assert found == CEILINGS


#: The Ubicloud runner class each placed lane names.
CLASSES: typ.Final[dict[tuple[str, str], str]] = {
    ("ci.yml", "build-test"): "ubicloud-standard-4",
    ("coverage-main.yml", "coverage-upload"): "ubicloud-standard-2",
}


def test_every_ubicloud_lane_places_each_kind_of_run_on_its_class(
    workflow_texts: dict[str, str],
) -> None:
    """A fork's pull request is hosted; every other run is on the lane's class.

    Read from the real files, so a lane moved to another class, a literal
    label or an inverted expression fails here until the class is updated.
    """
    placed = {
        (d.workflow, d.job): d.value
        for d in runs_on_declarations(workflow_texts)
        if "ubicloud" in str(d.value)
    }
    assert set(placed) == set(CLASSES)
    for lane, value in placed.items():
        assert selected_runner(value, is_fork=False) == CLASSES[lane], lane
        assert selected_runner(value, is_fork=True) == "ubuntu-latest", lane
        assert (
            selected_runner(value, is_fork=False, is_dependabot=True) == "ubuntu-latest"
        ), lane
