"""What must hold for every job the readers find in the real workflows.

The rules are stated over whatever the workflows declare, so adding or moving a
job needs no edit here. Each one first requires that its reader found something,
and constructed cases prove the readers' job scope and raw text.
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

#: The guard of every cache report call: always(), because the fallback
#: exception lives inside the readers action.
REPORT_GUARD: typ.Final = "always()"


def test_a_job_level_reusable_workflow_call_is_found() -> None:
    """Driven over a constructed call, so the job scope is proved to be read."""
    text = (
        "jobs:\n  call:\n    uses: leynos/shared-actions/.github/workflows/x.yml@abc\n"
    )
    found = shared_actions_references({"auto.yml": text})
    assert [(r.workflow, r.path, r.ref) for r in found] == [
        ("auto.yml", "leynos/shared-actions/.github/workflows/x.yml", "abc")
    ]


def test_every_coverage_step_has_its_cache_report_found(
    workflow_texts: dict[str, str],
) -> None:
    """One report row per coverage step, each unguarded at the job."""
    steps = [(workflow, job) for workflow, job, _ in coverage_jobs(workflow_texts)]
    found = [
        (report.workflow, report.job, report.guard, report.job_guard)
        for report in cache_reports(workflow_texts)
    ]

    assert steps, "no coverage step was found; the reader is broken"
    assert found == [(workflow, job, REPORT_GUARD, None) for workflow, job in steps]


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

    assert declarations, "no job declares runs-on; the reader is broken"
    assert [_unfolded(d.raw) for d in declarations] == [d.value for d in declarations]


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
    billable runner for days.
    """
    found = {
        f"{workflow}:{job_name}": job.get("timeout-minutes")
        for workflow, text in sorted(workflow_texts.items())
        for job_name, job in (parse(workflow, text).get("jobs") or {}).items()
        if isinstance(job, dict) and "ubicloud" in str(job.get("runs-on", ""))
    }

    assert found, "no Ubicloud job was found; the reader is broken"
    assert all(isinstance(minutes, int) for minutes in found.values()), found


def test_every_ubicloud_lane_keeps_untrusted_pull_requests_hosted(
    workflow_texts: dict[str, str],
) -> None:
    """Forks and Dependabot run on a hosted runner; other runs on Ubicloud.

    A literal label or an inverted expression fails here.
    """
    placed = {
        (d.workflow, d.job): d.value
        for d in runs_on_declarations(workflow_texts)
        if "ubicloud" in str(d.value)
    }

    assert placed, "no Ubicloud lane was found; the reader is broken"
    for lane, value in placed.items():
        trusted = selected_runner(value, is_fork=False)
        fork = selected_runner(value, is_fork=True)
        dependabot = selected_runner(value, is_fork=False, is_dependabot=True)
        assert str(trusted).startswith("ubicloud"), lane
        for untrusted in (fork, dependabot):
            assert untrusted is not None and "ubicloud" not in untrusted, lane
