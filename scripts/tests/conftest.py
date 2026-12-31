"""Shared set-up for the workflow contracts in this directory.

The readers live in `scripts/`, which is not a package and is not on
`sys.path` when pytest collects these files from the repository root.
pytest imports this module before any test module beside it, so putting
the directory on the path here lets every test import the readers
normally, rather than each carrying its own bootstrap.
"""

from __future__ import annotations

import collections.abc as cabc
import dataclasses
import json
import subprocess
import sys
import typing as typ
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))


@dataclasses.dataclass
class RunnerExecutionHarness:
    """Bundle fake Cargo, filesystem, and command-log inputs for runner tests."""

    tmp_path: Path
    monkeypatch: pytest.MonkeyPatch
    read_commands: typ.Callable[[], list[list[str]]]

    def fake_environment(self, configuration: typ.Any = None) -> dict[str, str]:
        """Create a fake Cargo executable with the requested outcomes."""
        from test_runner_fixtures import (
            FakeCargoConfiguration,
            fake_cargo_environment,
        )

        selected = configuration or FakeCargoConfiguration()
        return fake_cargo_environment(self.tmp_path, self.monkeypatch, selected)

    def run(self, environment: dict[str, str], cargo_arguments: tuple[str, ...]) -> int:
        """Run the test runner against the harness's fake Cargo executable."""
        import test_runner

        return test_runner.main(
            ["--cargo", environment["FAKE_CARGO"], "--", *cargo_arguments]
        )


def fake_coverage_show_env(
    calls: list[dict[str, typ.Any]],
    show_env_output: str,
    *,
    show_env_status: int = 0,
) -> cabc.Callable[..., subprocess.CompletedProcess[str]]:
    """Build a ``subprocess.run`` replacement recording show-env calls.

    Parameters
    ----------
    calls:
        Shared invocation log that receives the recorded call.
    show_env_output:
        Standard output returned when ``show_env_status`` is zero.
    show_env_status:
        Exit status of the simulated ``cargo llvm-cov show-env`` command.

    Returns
    -------
    collections.abc.Callable[..., subprocess.CompletedProcess[str]]
        Replacement for ``subprocess.run``.
    """

    def run(command: list[str], **options: typ.Any) -> subprocess.CompletedProcess[str]:
        """Record one show-env invocation and return its configured outcome."""
        calls.append(
            {
                "command": list(command),
                "env": dict(options.get("env") or {}),
                "cwd": options.get("cwd"),
                "timeout": options.get("timeout"),
            }
        )
        return subprocess.CompletedProcess(
            command,
            show_env_status,
            stdout=show_env_output if show_env_status == 0 else "",
            stderr="" if show_env_status == 0 else "show-env failed\n",
        )

    return run


def fake_coverage_runner(
    calls: list[dict[str, typ.Any]],
    *,
    runner_status: int = 0,
) -> cabc.Callable[..., int]:
    """Build a runner replacement recording prepared commands and environments.

    Parameters
    ----------
    calls:
        Shared invocation log that receives the recorded call.
    runner_status:
        Exit status returned by the simulated preparation runner.

    Returns
    -------
    collections.abc.Callable[..., int]
        Replacement for ``prepare_coverage_nested._run_runner``.
    """

    def run_runner(
        command: list[str],
        context: typ.Any,
        timeout: float,
        environment: cabc.Mapping[str, str],
    ) -> int:
        """Record the runner command, environment and remaining budget."""
        calls.append(
            {
                "command": list(command),
                "env": dict(environment),
                "cwd": context.working,
                "timeout": timeout,
            }
        )
        return runner_status

    return run_runner


@pytest.fixture
def cargo_command_reader(tmp_path: Path) -> typ.Callable[[], list[list[str]]]:
    """Read fake Cargo invocations after each runner execution."""
    command_file = tmp_path / "commands.jsonl"

    def read_commands() -> list[list[str]]:
        """Return the recorded Cargo commands, or an empty list when none exist."""
        if not command_file.exists():
            return []
        return [json.loads(line) for line in command_file.read_text().splitlines()]

    return read_commands


@pytest.fixture
def runner_harness(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    cargo_command_reader: typ.Callable[[], list[list[str]]],
) -> RunnerExecutionHarness:
    """Provide the shared process-order and phase-failure test harness."""
    return RunnerExecutionHarness(tmp_path, monkeypatch, cargo_command_reader)


@pytest.fixture(name="workflow_texts")
def fixture_workflow_texts() -> dict[str, str]:
    """Return every workflow file's text, keyed by file name.

    Imported here rather than at the top of the module: the spelling
    helper's tests share this directory and run without PyYAML, so a
    module-level import of the readers would break their collection.
    """
    from workflow_contracts import load_workflow_documents

    return load_workflow_documents()
