"""Lanes with UI tests provision the MSRV toolchain before using it.

The UI verification tests resolve the toolchain named by `rust-version`
through Rustup and never install it, so each covered lane installs it before
the test or coverage selection starts. The contract reads the parsed workflows
and checks the order and that the version comes from the manifest rather than
a restated number.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest
import yaml

REPOSITORY = Path(__file__).resolve().parents[2]
WORKFLOW_JOBS = (
    ("ci.yml", "build-test"),
    ("coverage-main.yml", "coverage-upload"),
)


def _steps(workflow: str, job: str) -> list[dict[str, object]]:
    """Return the named job's steps."""
    document = yaml.safe_load(
        (REPOSITORY / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
    )
    return list(document["jobs"][job]["steps"])


@pytest.mark.parametrize(("workflow", "job"), WORKFLOW_JOBS)
def test_lane_installs_the_msrv_before_using_ui_harnesses(
    workflow: str, job: str
) -> None:
    """Install the manifest's MSRV toolchain ahead of tests and coverage."""
    steps = _steps(workflow, job)
    install = [
        index
        for index, step in enumerate(steps)
        if "rustup toolchain install" in str(step.get("run", ""))
    ]
    starts = [
        index
        for index, step in enumerate(steps)
        if "/generate-coverage@" in str(step.get("uses", ""))
        or str(step.get("run", "")).startswith("make test")
        or str(step.get("run", "")).strip()
        in {"make prepare-coverage-nested", "make warm-cache"}
    ]
    assert install, f"{workflow}:{job} must install the MSRV toolchain"
    assert starts, f"{workflow}:{job} must run UI-testing or coverage steps"
    assert install[0] < starts[0], (
        f"{workflow}:{job}: the MSRV must be installed before UI harnesses run"
    )
    command = str(steps[install[0]]["run"])
    assert "rust_version" in command, "the MSRV must come from the manifest"
    assert "pipefail" in command, "a failed cargo metadata must stop the step"
    assert not re.search(r"\b1\.\d+\.\d+\b", command), "no restated version"
