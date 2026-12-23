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
import subprocess
import sys
from collections.abc import Mapping
from dataclasses import dataclass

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
        default=DEFAULT_PREPARATION_TIMEOUT,
        help="maximum preparation time in seconds (default: 3600)",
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


def _show_env(
    cargo_command: tuple[str, ...],
    manifest_path: pathlib.Path,
    inherited: Mapping[str, str],
    working_directory: pathlib.Path,
) -> tuple[int, str, str]:
    """Run ``cargo llvm-cov show-env`` with show-env leaks unset."""
    environment = {
        key: value for key, value in inherited.items() if key not in SHOW_ENV_LEAKS
    }
    completed = subprocess.run(
        [
            *cargo_command,
            "llvm-cov",
            "show-env",
            "--manifest-path",
            str(manifest_path),
        ],
        cwd=working_directory,
        env=environment,
        check=False,
        capture_output=True,
        text=True,
    )
    return completed.returncode, completed.stdout, completed.stderr


def _fail(message: str, inherited: Mapping[str, str] | None = None) -> int:
    """Write a redacted preparation failure and return a nonzero status."""
    safe = redact_diagnostic_text(message, inherited) if inherited else message
    print(f"coverage preparation: {safe}", file=sys.stderr, flush=True)
    return 2


class _PreparationFailure(Exception):
    """An actionable failure that stops coverage preparation before the runner."""


def _show_env_output(
    cargo_command: tuple[str, ...],
    manifest_path: pathlib.Path,
    inherited: Mapping[str, str],
    working: pathlib.Path,
) -> str:
    """Return show-env output or fail with the actionable invocation error."""
    try:
        status, stdout, stderr = _show_env(
            cargo_command, manifest_path, inherited, working
        )
    except OSError as exc:
        message = f"could not run cargo llvm-cov show-env: {exc}"
        raise _PreparationFailure(message) from exc
    if status != 0:
        if stderr:
            sys.stderr.write(redact_diagnostic_text(stderr, inherited))
        message = f"cargo llvm-cov show-env exited with status {status}"
        raise _PreparationFailure(message)
    return stdout


@dataclass(frozen=True)
class _PreparationContext:
    """Manifest, environment and working directory for one preparation run."""

    manifest_path: pathlib.Path
    manifest: pathlib.Path
    inherited: Mapping[str, str]
    working: pathlib.Path
    cargo_command: tuple[str, ...]


def _preparation_environment(
    context: _PreparationContext,
) -> tuple[dict[str, str], pathlib.Path, list[str]]:
    """Derive the runner environment, target directory and selection arguments."""
    try:
        selection = coverage_inputs(context.inherited)
    except ValueError as exc:
        raise _PreparationFailure(str(exc)) from exc
    stdout = _show_env_output(
        context.cargo_command,
        context.manifest_path,
        context.inherited,
        context.working,
    )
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


def main(
    arguments: list[str] | None = None,
    *,
    environment: Mapping[str, str] | None = None,
    working_directory: pathlib.Path | None = None,
) -> int:
    """Prepare selected UI harnesses under the coverage build environment."""
    parsed = _parse_arguments([] if arguments is None else arguments)
    inherited = os.environ if environment is None else environment
    working = pathlib.Path.cwd() if working_directory is None else working_directory
    preflight = _preflight(inherited)
    if preflight is not None:
        return _fail(preflight, inherited)
    manifest_path = pathlib.Path(parsed.manifest_path)
    manifest = manifest_path if manifest_path.is_absolute() else working / manifest_path
    cargo_command = _cargo_command(inherited)
    context = _PreparationContext(
        manifest_path, manifest, inherited, working, cargo_command
    )
    try:
        runner_env, target_directory, runner_args = _preparation_environment(context)
    except _PreparationFailure as exc:
        return _fail(str(exc), inherited)
    command = _runner_command(
        sys.executable, cargo_command, parsed.timeout, runner_args
    )
    completed = subprocess.run(command, cwd=working, env=runner_env, check=False)
    if completed.returncode != 0:
        return completed.returncode
    print(
        f"coverage preparation: nested UI harnesses prepared under {target_directory}",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
