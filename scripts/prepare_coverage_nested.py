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
    manifest_path = pathlib.Path(parsed.manifest_path)
    preflight = _preflight(inherited)
    if preflight is not None:
        return _fail(preflight, inherited)
    manifest = manifest_path if manifest_path.is_absolute() else working / manifest_path
    cargo_command = _cargo_command(inherited)
    try:
        features, with_default, use_nextest = coverage_inputs(inherited)
    except ValueError as exc:
        return _fail(str(exc), inherited)
    try:
        status, stdout, stderr = _show_env(
            cargo_command, manifest_path, inherited, working
        )
    except OSError as exc:
        return _fail(f"could not run cargo llvm-cov show-env: {exc}", inherited)
    if status != 0:
        if stderr:
            sys.stderr.write(redact_diagnostic_text(stderr, inherited))
        return _fail(f"cargo llvm-cov show-env exited with status {status}", inherited)
    try:
        printed = parse_show_env(stdout)
        coverage_environment, target_directory = build_coverage_environment(
            printed, manifest, working_directory=working
        )
    except ValueError as exc:
        return _fail(str(exc), inherited)
    runner_env = runner_environment(inherited, coverage_environment)
    try:
        arguments_for_runner = runner_arguments(
            manifest_path,
            target_directory,
            features,
            with_default_features=with_default,
            use_cargo_nextest=use_nextest,
        )
    except ValueError as exc:
        return _fail(str(exc), inherited)
    command = _runner_command(
        sys.executable, cargo_command, parsed.timeout, arguments_for_runner
    )
    completed = subprocess.run(
        command,
        cwd=working,
        env=runner_env,
        check=False,
    )
    if completed.returncode != 0:
        return completed.returncode
    print(
        f"coverage preparation: nested UI harnesses prepared under {target_directory}",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
