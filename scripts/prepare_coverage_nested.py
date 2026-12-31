#!/usr/bin/env python3
"""Prepare nested-Cargo UI harnesses in the coverage environment.

The shared ``generate-coverage`` action runs ``cargo llvm-cov`` without a
preparation hook, and its build-only mode never executes trybuild fixtures.
This Podbot-owned entry point derives the same normalized coverage environment
with ``cargo llvm-cov show-env`` and runs the repository test runner's
``--prepare-nested`` mode before the timed coverage action starts. The shared
action then reuses the prepared per-test scratch trees in its real fixture run.
"""

from __future__ import annotations

import argparse
import math
import os
import pathlib
import shlex
import signal
import subprocess
import sys
import time
from collections.abc import Mapping
from dataclasses import dataclass
from types import FrameType

from coverage_environment import (
    REJECTED_INHERITED_DIRECTORIES,
    SHOW_ENV_LEAKS,
    build_coverage_environment,
    coverage_inputs,
    parse_show_env,
    runner_arguments,
    runner_environment,
)
from test_runner_diagnostics import redact_diagnostic_text

#: Default preparation deadline in seconds, matching the Make preparation target.
DEFAULT_PREPARATION_TIMEOUT = 3600.0

#: The runner script invoked in preparation mode.
RUNNER_SCRIPT = pathlib.Path(__file__).resolve().with_name("test_runner.py")

#: Grace after the runner's own deadline for startup and terminal cleanup.
#: Supervisor termination allows up to 1.5 seconds each for SIGTERM, SIGKILL
#: and two root waits, followed by a 2-second pipe drain and 1-second reader
#: joins: about 10 seconds worst case. This leaves headroom for Python startup
#: and bounded diagnostics before the wrapper escalates to ``kill()``.
RUNNER_EXIT_GRACE = 30.0

#: Termination grace for an outer wrapper timeout before killing the runner.
RUNNER_TERMINATE_GRACE = 15.0


def _positive_timeout(value: str) -> float:
    """Parse a finite, positive preparation deadline."""
    try:
        timeout = float(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("timeout must be a number of seconds") from exc
    if not math.isfinite(timeout):
        raise argparse.ArgumentTypeError("timeout must be a finite number of seconds")
    if timeout <= 0:
        raise argparse.ArgumentTypeError("timeout must be greater than zero")
    return timeout


def _parse_arguments(arguments: list[str] | None) -> argparse.Namespace:
    """Parse the coverage preparation entry point's options."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--manifest-path",
        default="Cargo.toml",
        help="Cargo manifest shared with the coverage action",
    )
    parser.add_argument(
        "--timeout",
        type=_positive_timeout,
        default=None,
        help=(
            "maximum preparation time in seconds "
            "(default: PODBOT_TEST_PREP_TIMEOUT or 3600)"
        ),
    )
    return parser.parse_args(arguments)


def _preflight(environment: Mapping[str, str]) -> str | None:
    """Return a failure message for unsupported inherited directory overrides."""
    overridden = sorted(
        name for name in REJECTED_INHERITED_DIRECTORIES if environment.get(name)
    )
    if not overridden:
        return None
    return (
        "does not support "
        + ", ".join(overridden)
        + "; unset it so preparation shares cargo-llvm-cov's directories"
    )


def _cargo_command(inherited: Mapping[str, str]) -> tuple[str, ...]:
    """Resolve the Cargo command from the environment or PATH."""
    configured = inherited.get("CARGO", "cargo")
    parts = tuple(shlex.split(configured))
    return parts or ("cargo",)


def _fail(
    message: str,
    inherited: Mapping[str, str] | None = None,
    *,
    status: int = 2,
) -> int:
    """Write a redacted preparation failure and return its exit status."""
    safe = redact_diagnostic_text(message, inherited) if inherited else message
    print(f"coverage preparation: {safe}", file=sys.stderr, flush=True)
    return status


class _PreparationFailure(Exception):
    """An actionable failure that stops coverage preparation before the runner."""

    def __init__(self, message: str, *, status: int = 2) -> None:
        """Record a redacted failure message and its process exit status."""
        super().__init__(message)
        self.status = status


@dataclass(frozen=True)
class _PreparationContext:
    """Manifest, environment, deadline and working directory for preparation."""

    manifest_path: pathlib.Path
    manifest: pathlib.Path
    inherited: Mapping[str, str]
    working: pathlib.Path
    cargo_command: tuple[str, ...]
    deadline: float


def _remaining_timeout(context: _PreparationContext, stage: str) -> float:
    """Return the budget left for a step, or fail once the deadline has passed."""
    remaining = context.deadline - time.monotonic()
    if remaining <= 0:
        message = f"coverage preparation deadline expired before {stage}"
        raise _PreparationFailure(message, status=124)
    return remaining


def _show_env(context: _PreparationContext, timeout: float) -> tuple[int, str, str]:
    """Run ``cargo llvm-cov show-env`` within the remaining preparation budget."""
    environment = {
        key: value
        for key, value in context.inherited.items()
        if key not in SHOW_ENV_LEAKS
    }
    completed = subprocess.run(
        [
            *context.cargo_command,
            "llvm-cov",
            "show-env",
            "--manifest-path",
            str(context.manifest_path),
        ],
        cwd=context.working,
        env=environment,
        check=False,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    return completed.returncode, completed.stdout, completed.stderr


def _show_env_output(context: _PreparationContext) -> str:
    """Return show-env output or fail with the actionable invocation error."""
    timeout = _remaining_timeout(context, "cargo llvm-cov show-env")
    try:
        status, stdout, stderr = _show_env(context, timeout)
    except subprocess.TimeoutExpired as exc:
        message = (
            "cargo llvm-cov show-env did not finish within the preparation deadline"
        )
        raise _PreparationFailure(message, status=124) from exc
    except OSError as exc:
        message = f"could not run cargo llvm-cov show-env: {exc}"
        raise _PreparationFailure(message) from exc
    if status != 0:
        if stderr:
            sys.stderr.write(redact_diagnostic_text(stderr, context.inherited))
        message = f"cargo llvm-cov show-env exited with status {status}"
        raise _PreparationFailure(message)
    return stdout


def _preparation_environment(
    context: _PreparationContext,
) -> tuple[dict[str, str], pathlib.Path, list[str]]:
    """Derive the runner environment, target directory and selection arguments."""
    try:
        selection = coverage_inputs(context.inherited)
    except ValueError as exc:
        raise _PreparationFailure(str(exc)) from exc
    stdout = _show_env_output(context)
    try:
        printed = parse_show_env(stdout)
        coverage_environment, target_directory = build_coverage_environment(
            printed, context.manifest, working_directory=context.working
        )
        runner_args = runner_arguments(
            context.manifest_path, target_directory, selection
        )
    except ValueError as exc:
        raise _PreparationFailure(str(exc)) from exc
    return (
        runner_environment(context.inherited, coverage_environment),
        target_directory,
        runner_args,
    )


def _runner_command(
    runner_python: str,
    cargo_command: tuple[str, ...],
    timeout: float,
    runner_args: list[str],
) -> list[str]:
    """Return the supervised preparation command with an explicit deadline."""
    return [
        runner_python,
        str(RUNNER_SCRIPT),
        "--cargo",
        " ".join(shlex.quote(part) for part in cargo_command),
        "--prepare-nested",
        "--timeout",
        f"{timeout:g}",
        "--",
        *runner_args,
    ]


def _resolved_timeout(
    parsed_timeout: float | None, inherited: Mapping[str, str]
) -> float:
    """Resolve the CLI timeout, then PODBOT_TEST_PREP_TIMEOUT, then 3600 seconds."""
    if parsed_timeout is not None:
        return parsed_timeout
    configured = inherited.get("PODBOT_TEST_PREP_TIMEOUT")
    if not configured:
        return DEFAULT_PREPARATION_TIMEOUT
    try:
        return _positive_timeout(configured)
    except argparse.ArgumentTypeError as exc:
        raise _PreparationFailure(f"PODBOT_TEST_PREP_TIMEOUT: {exc}") from exc


def _run_runner(
    command: list[str],
    context: _PreparationContext,
    timeout: float,
    environment: Mapping[str, str],
) -> int:
    """Run the supervised preparation and forward a wrapper SIGTERM to it."""
    process: subprocess.Popen | None = None
    pending_sigterm = False
    previous = signal.getsignal(signal.SIGTERM)

    def forward_sigterm(_signum: int, _frame: FrameType | None) -> None:
        """Pass wrapper termination on so the runner can clean up its children."""
        nonlocal pending_sigterm
        if process is None:
            pending_sigterm = True
        elif process.poll() is None:
            process.send_signal(signal.SIGTERM)

    signal.signal(signal.SIGTERM, forward_sigterm)
    try:
        try:
            process = subprocess.Popen(command, cwd=context.working, env=environment)
        except OSError as exc:
            message = f"could not run the coverage preparation runner: {exc}"
            raise _PreparationFailure(message) from exc
        if pending_sigterm:
            process.send_signal(signal.SIGTERM)
        try:
            return process.wait(timeout=timeout + RUNNER_EXIT_GRACE)
        except subprocess.TimeoutExpired as exc:
            _stop_runner(process)
            message = "coverage preparation runner did not finish within the deadline"
            raise _PreparationFailure(message, status=124) from exc
    finally:
        signal.signal(signal.SIGTERM, previous)


def _stop_runner(process: subprocess.Popen) -> None:
    """Terminate a runner that outlived its deadline, killing it if necessary."""
    process.terminate()
    try:
        process.wait(timeout=RUNNER_TERMINATE_GRACE)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def main(
    arguments: list[str] | None = None,
    *,
    environment: Mapping[str, str] | None = None,
    working_directory: pathlib.Path | None = None,
) -> int:
    """Prepare selected UI harnesses under the coverage build environment.

    Parameters
    ----------
    arguments:
        Optional command-line arguments without the program name; ``None``
        reads the process arguments.
    environment:
        Environment to inspect and derive coverage inputs from; ``None``
        reads ``os.environ``.
    working_directory:
        Invocation directory for relative paths and the runner; ``None``
        uses the current process working directory.

    Returns
    -------
    int
        Zero on success, 124 when the preparation deadline expires, or the
        runner/configuration failure status.
    """
    parsed = _parse_arguments([] if arguments is None else arguments)
    inherited = os.environ if environment is None else environment
    working = pathlib.Path.cwd() if working_directory is None else working_directory
    preflight = _preflight(inherited)
    if preflight is not None:
        return _fail(preflight, inherited)
    try:
        timeout = _resolved_timeout(parsed.timeout, inherited)
    except _PreparationFailure as exc:
        return _fail(str(exc), inherited, status=exc.status)
    manifest_path = pathlib.Path(parsed.manifest_path)
    manifest = manifest_path if manifest_path.is_absolute() else working / manifest_path
    cargo_command = _cargo_command(inherited)
    context = _PreparationContext(
        manifest_path,
        manifest,
        inherited,
        working,
        cargo_command,
        time.monotonic() + timeout,
    )
    try:
        runner_env, target_directory, runner_args = _preparation_environment(context)
        runner_timeout = _remaining_timeout(context, "the preparation runner")
        command = _runner_command(
            sys.executable, cargo_command, runner_timeout, runner_args
        )
        status = _run_runner(command, context, runner_timeout, runner_env)
    except _PreparationFailure as exc:
        return _fail(str(exc), inherited, status=exc.status)
    if status != 0:
        if status < 0:
            return 128 - status
        return status
    print(
        f"coverage preparation: nested UI harnesses prepared under {target_directory}",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
