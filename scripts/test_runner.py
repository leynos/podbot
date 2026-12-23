#!/usr/bin/env python3
"""Run Cargo tests while executing nested-Cargo contracts after Cargo exits.

This runner separates compilation from execution for targets that invoke
nested Cargo, so the parent Cargo process has exited before trybuild starts.
All other selected Cargo tests and the default doctest phase remain available.

Usage
-----
Pass Cargo test arguments after the runner's ``--`` separator, for example:

    python scripts/test_runner.py -- --all-targets --all-features
"""

from __future__ import annotations

import argparse
import math
import os
import pathlib
import re
import shlex
import sys
from collections.abc import Mapping
from typing import NoReturn

from test_runner_cargo import RunnerCommandFailure, load_cargo_metadata
from test_runner_context import TestRunnerContext
from test_runner_diagnostics import (
    _redact_environment_secret_values,
    redact_diagnostic_text,
)
from test_runner_models import RunnerError
from test_runner_nested import report_offline_remediation
from test_runner_options import parse_cargo_test_options
from test_runner_phases import run_nested_preparation, run_test_plan
from test_runner_plan import create_test_plan
from test_runner_sccache import start_configured_sccache
from test_runner_supervise import supervise_command
from test_runner_supervisor import ProcessSupervisor

_ATTACHED_UNKNOWN_ARGUMENT = re.compile(
    r"(?P<option>--?[^\s=]+)=(?:\"[^\"]*\"|'[^']*'|[^\s]+)"
)
_DIAGNOSTIC_TRUNCATION_MARKER = "... [truncated]"


class _RedactingArgumentParser(argparse.ArgumentParser):
    """Redact runner errors without changing arguments forwarded to Cargo."""

    def __init__(self, diagnostic_environment: Mapping[str, str]) -> None:
        """Store the environment used to redact diagnostics, and set the description."""
        self._diagnostic_environment = diagnostic_environment
        super().__init__(description=__doc__)

    def error(self, message: str) -> NoReturn:
        """Redact parser-generated text before argparse writes it to stderr."""
        safe_message = _redact_attached_unknown_argument_values(
            redact_diagnostic_text(message, self._diagnostic_environment)
        )
        super().error(safe_message)


def _redact_attached_unknown_argument_values(message: str) -> str:
    """Hide values argparse echoes for options it does not recognize."""
    heading = "unrecognized arguments:"
    was_truncated = message.endswith(_DIAGNOSTIC_TRUNCATION_MARKER)
    content = (
        message[: -len(_DIAGNOSTIC_TRUNCATION_MARKER)] if was_truncated else message
    )
    prefix, separator, arguments = content.partition(heading)
    if not separator:
        return message
    safe_arguments = _ATTACHED_UNKNOWN_ARGUMENT.sub(r"\g<option>=<redacted>", arguments)
    marker = _DIAGNOSTIC_TRUNCATION_MARKER if was_truncated else ""
    return f"{prefix}{heading}{safe_arguments}{marker}"


def _redact_captured_diagnostic(message: str) -> str:
    """Sanitize captured stderr line by line while preserving its boundaries."""
    message = _redact_environment_secret_values(message, os.environ)
    return re.sub(
        r"[^\r\n]+",
        lambda line: redact_diagnostic_text(line.group(), os.environ),
        message,
    )


def main(arguments: list[str] | None = None, *, enable_subreaper: bool = False) -> int:
    """Run Cargo tests using the repository's nested-target registry.

    Examples
    --------
    >>> main(["--cargo", "false", "--", "--bad-option"]) != 0
    True
    """
    parsed = _parse_arguments(arguments)
    try:
        return _run_parsed_arguments(parsed, enable_subreaper)
    except RunnerCommandFailure as exc:
        if exc.diagnostic:
            sys.stderr.write(_redact_captured_diagnostic(exc.diagnostic))
        if exc.summary is not None:
            print(
                "test runner: " + redact_diagnostic_text(exc.summary, os.environ),
                file=sys.stderr,
            )
        return exc.status
    except (OSError, RunnerError) as exc:
        print(
            "test runner: " + redact_diagnostic_text(str(exc), os.environ),
            file=sys.stderr,
        )
        return 2


def _parse_arguments(
    arguments: list[str] | None,
    diagnostic_environment: Mapping[str, str] | None = None,
) -> argparse.Namespace:
    """Parse runner controls separately from Cargo's test arguments."""
    environment = (
        os.environ if diagnostic_environment is None else diagnostic_environment
    )
    parser = _RedactingArgumentParser(environment)
    parser.add_argument(
        "--cargo",
        default=os.environ.get("CARGO", "cargo"),
        help="Cargo command used for metadata and build phases",
    )
    parser.add_argument(
        "--timeout",
        type=_positive_float,
        default=None,
        help=(
            "maximum total run time in seconds "
            "(default: 1800 for verification, 3600 for preparation)"
        ),
    )
    parser.add_argument(
        "--watch-interval",
        type=_positive_float,
        default=30.0,
        help="seconds between process and lock diagnostic snapshots",
    )
    parser.add_argument(
        "--supervise",
        action="store_true",
        help="run the command after `--` with bounded process supervision",
    )
    parser.add_argument(
        "--prepare-nested",
        action="store_true",
        help=(
            "run only the selected nested-Cargo harnesses to prepare their "
            "scratch trees before timed verification"
        ),
    )
    parser.add_argument("cargo_arguments", nargs=argparse.REMAINDER)
    parsed = parser.parse_args(arguments)
    if parsed.prepare_nested and parsed.supervise:
        parser.error("--prepare-nested cannot be combined with --supervise")
    if parsed.timeout is None:
        try:
            parsed.timeout = _default_timeout(parsed.prepare_nested, environment)
        except argparse.ArgumentTypeError as exc:
            variable = (
                "PODBOT_TEST_PREP_TIMEOUT"
                if parsed.prepare_nested
                else "PODBOT_TEST_TIMEOUT"
            )
            parser.error(f"{variable}: {exc}")
    return parsed


def _default_timeout(prepare_nested: bool, environment: Mapping[str, str]) -> float:
    """Resolve the phase-specific timeout from its stated environment fallback."""
    variable = "PODBOT_TEST_PREP_TIMEOUT" if prepare_nested else "PODBOT_TEST_TIMEOUT"
    fallback = "3600" if prepare_nested else "1800"
    return _positive_float(environment.get(variable, fallback))


def _cargo_arguments(parsed: argparse.Namespace) -> list[str]:
    """Remove the separator consumed by the runner from Cargo's arguments."""
    arguments = list(parsed.cargo_arguments)
    if arguments and arguments[0] == "--":
        arguments.pop(0)
    return arguments


def _run_parsed_arguments(
    parsed: argparse.Namespace,
    enable_subreaper: bool,
) -> int:
    """Dispatch supervised commands or the phased Cargo test workflow."""
    cargo_arguments = _cargo_arguments(parsed)
    if parsed.supervise:
        return supervise_command(
            cargo_arguments,
            parsed.timeout,
            parsed.watch_interval,
            enable_subreaper=enable_subreaper,
        )
    return _run_cargo_tests(parsed, cargo_arguments, enable_subreaper)


def _run_cargo_tests(
    parsed: argparse.Namespace,
    cargo_arguments: list[str],
    enable_subreaper: bool,
) -> int:
    """Load Cargo metadata, build the phase plan, and run its test phases."""
    cargo_command = tuple(shlex.split(parsed.cargo))
    if not cargo_command:
        raise RunnerError("the Cargo command is empty")
    cwd = pathlib.Path.cwd().resolve()
    options = parse_cargo_test_options(cargo_arguments, cwd=cwd)
    environment = os.environ.copy()
    start_configured_sccache(environment)
    with ProcessSupervisor(
        parsed.timeout,
        parsed.watch_interval,
        enable_subreaper=enable_subreaper,
    ) as supervisor:
        context = TestRunnerContext(cargo_command, cwd, environment, supervisor)
        try:
            metadata = load_cargo_metadata(context, options)
        except RunnerCommandFailure:
            if parsed.prepare_nested:
                report_offline_remediation(environment, options, phase="preparation")
            raise
        plan = create_test_plan(metadata, options)
        environment["CARGO_TARGET_DIR"] = str(plan.target_directory)
        context = TestRunnerContext(
            cargo_command, plan.workspace_root, environment, supervisor
        )
        if parsed.prepare_nested:
            return run_nested_preparation(context, plan)
        return run_test_plan(context, plan)


def _positive_float(value: str) -> float:
    """Parse a positive number of seconds for timeout controls."""
    try:
        seconds = float(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be a number of seconds") from exc
    if not math.isfinite(seconds):
        raise argparse.ArgumentTypeError("must be a finite number of seconds")
    if seconds <= 0:
        raise argparse.ArgumentTypeError("must be greater than zero")
    return seconds


if __name__ == "__main__":
    raise SystemExit(main(enable_subreaper=True))
