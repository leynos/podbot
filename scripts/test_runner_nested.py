"""Build and execute registered test harnesses that launch nested Cargo."""

from __future__ import annotations

import pathlib
import sys
import time
import typing as typ
from dataclasses import dataclass

from test_runner_cargo import (
    create_test_runtime_environment,
    ensure_test_runtime_tmpdir,
    parse_cargo_json_message,
    select_test_executables,
)
from test_runner_commands import without_message_format, without_package_selection
from test_runner_context import TestRunnerContext
from test_runner_diagnostics import redact_diagnostic_text
from test_runner_models import CargoTestOptions, CargoTestPlan, RunnerError, Target
from test_runner_supervisor import CommandRequest


def run_nested_target(
    context: TestRunnerContext,
    plan: CargoTestPlan,
    target: Target,
    *,
    phase: str = "verification",
) -> int:
    """Build one registered test target, then invoke its current artefact.

    Parameters
    ----------
    context, plan, target, phase:
        Runner context, selected plan, registered target and diagnostic phase.

    Returns
    -------
    int
        Zero on success, otherwise the failing stage status.
    """
    started = time.monotonic()
    key = (target.package_id, target.name)
    status, messages = _build_nested_target(context, plan, target, phase=phase)
    if status != 0:
        _report_stage_failure(
            context, StageFailure(phase, target, "build", started, status)
        )
        report_offline_remediation(context.environment, plan.options, phase=phase)
        return status
    try:
        executable = select_test_executables(messages, (target,))[key]
    except RunnerError as exc:
        _report_artefact_selection_failure(
            context,
            exc,
            StageFailure(phase, target, "artefact selection", started, 2),
        )
        return 2
    package = _selected_target_package(plan, target)
    if package is None:
        _report_package_lookup_failure(context, phase, target, started)
        return 2
    environment = _harness_environment(context, package, executable, messages)
    arguments = _harness_arguments(plan)
    print(
        f"== Running {target.package_name}:{target.name} after Cargo exited ==",
        flush=True,
    )
    harness_started = time.monotonic()
    status = context.supervisor.run_inherited(
        CommandRequest(
            [str(executable), *arguments],
            target.manifest_dir,
            environment,
            f"{target.package_name}:{target.name} test harness",
        )
    )
    if status != 0:
        _report_stage_failure(
            context,
            StageFailure(phase, target, "harness execution", harness_started, status),
        )
    else:
        elapsed = time.monotonic() - started
        print(
            f"== {phase}: {target.package_name}:{target.name} "
            f"completed in {elapsed:.1f}s ==",
            flush=True,
        )
    return status


@dataclass(frozen=True)
class StageFailure:
    """Identity, stage, start time and status of one nested-target failure.

    Attributes
    ----------
    phase:
        ``"preparation"`` or ``"verification"`` label.
    target:
        Registered target whose stage failed.
    stage:
        Failing stage name, such as ``"build"`` or ``"harness execution"``.
    started:
        Monotonic start time used to compute elapsed seconds.
    status:
        Nonzero process status returned by the failing stage.
    """

    phase: str
    target: Target
    stage: str
    started: float
    status: int


def _report_stage_failure(context: TestRunnerContext, failure: StageFailure) -> None:
    """Report phase, harness, elapsed time and failing stage on stderr."""
    elapsed = time.monotonic() - failure.started
    message = (
        f"test runner: {failure.phase} failed for "
        f"{failure.target.package_name}:{failure.target.name} "
        f"at stage={failure.stage} after {elapsed:.1f}s "
        f"with status {failure.status}"
    )
    print(
        redact_diagnostic_text(message, context.environment),
        file=sys.stderr,
        flush=True,
    )


def report_offline_remediation(
    environment: dict[str, str],
    options: CargoTestOptions,
    *,
    phase: str,
) -> None:
    """Explain how to supply missing inputs for an offline preparation run.

    Parameters
    ----------
    environment:
        Context environment used to redact emitted diagnostics.
    options:
        Parsed Cargo options carrying offline/frozen selection flags.
    phase:
        Current runner phase; advice is emitted only for preparation.

    Returns
    -------
    None
        Advice is written to standard error when applicable.
    """
    if phase != "preparation" or not any(
        flag in options.common for flag in ("--offline", "--frozen")
    ):
        return
    message = (
        "test runner: offline preparation failed; ensure every dependency is "
        "prefetched with 'cargo fetch --locked' in the workspace (or remove "
        "--offline/--frozen from TEST_FLAGS), then retry"
    )
    print(
        redact_diagnostic_text(message, environment),
        file=sys.stderr,
        flush=True,
    )


def _build_nested_target(
    context: TestRunnerContext,
    plan: CargoTestPlan,
    target: Target,
    *,
    phase: str = "verification",
) -> tuple[int, list[dict[str, typ.Any]]]:
    """Run and reap Cargo's JSON build before returning artefact messages."""
    verb = "Preparing" if phase == "preparation" else "Building"
    print(
        f"== {verb} nested-Cargo target {target.package_name}:{target.name} ==",
        flush=True,
    )
    messages: list[dict[str, typ.Any]] = []
    status = _run_json_build(
        context,
        _nested_build_command(context, plan, target),
        messages,
    )
    print(f"Cargo no-run build exited with status {status}.", flush=True)
    return status, messages


def _nested_build_command(
    context: TestRunnerContext,
    plan: CargoTestPlan,
    target: Target,
) -> list[str]:
    """Select exactly one registered target and force structured build output."""
    return [
        *context.cargo_command,
        "test",
        *without_message_format(without_package_selection(plan.options.common)),
        "--package",
        target.package_name,
        *target.cargo_selector(),
        "--no-run",
        "--message-format=json-render-diagnostics",
    ]


def _harness_environment(
    context: TestRunnerContext,
    package: dict[str, typ.Any],
    executable: pathlib.Path,
    messages: list[dict[str, typ.Any]],
) -> dict[str, str]:
    """Build the isolated runtime environment for one nested harness."""
    environment = create_test_runtime_environment(
        context, package, executable, messages
    )
    ensure_test_runtime_tmpdir(environment)
    return environment


def _harness_arguments(plan: CargoTestPlan) -> list[str]:
    """Forward the configured test filter and libtest arguments."""
    arguments = [plan.options.test_filter] if plan.options.test_filter else []
    arguments.extend(plan.options.harness_args)
    return arguments


def _report_artefact_selection_failure(
    context: TestRunnerContext,
    exc: RunnerError,
    failure: StageFailure,
) -> None:
    """Report an artefact selection error, then the failed nested stage."""
    print(
        "test runner: " + redact_diagnostic_text(str(exc), context.environment),
        file=sys.stderr,
    )
    _report_stage_failure(context, failure)


def _report_package_lookup_failure(
    context: TestRunnerContext,
    phase: str,
    target: Target,
    started: float,
) -> None:
    """Explain that the selected package is missing from the test plan."""
    message = (
        "test runner: selected package "
        f"{target.package_name} is missing from the test plan"
    )
    print(redact_diagnostic_text(message, context.environment), file=sys.stderr)
    _report_stage_failure(
        context, StageFailure(phase, target, "package lookup", started, 2)
    )


def _selected_target_package(
    plan: CargoTestPlan,
    target: Target,
) -> dict[str, typ.Any] | None:
    """Find the metadata package that owns this selected target."""
    return next(
        (
            package
            for package in plan.selected_packages
            if package.get("id") == target.package_id
        ),
        None,
    )


def _run_json_build(
    context: TestRunnerContext,
    command: list[str],
    messages: list[dict[str, typ.Any]],
) -> int:
    """Stream a JSON-mode Cargo build and retain its current artefacts."""

    def emit_line(line: str) -> None:
        """Collect a Cargo JSON message, or pass a non-JSON line straight through."""
        message = parse_cargo_json_message(line)
        if message is None:
            sys.stdout.write(line)
            sys.stdout.flush()
            return
        messages.append(message)
        _write_rendered_diagnostic(message)

    return context.supervisor.run_lines(
        CommandRequest(
            command,
            context.cwd,
            context.environment,
            "Cargo nested-target build",
        ),
        emit_line,
    )


def _write_rendered_diagnostic(message: dict[str, typ.Any]) -> None:
    """Write Cargo's human-readable diagnostic without echoing its JSON."""
    diagnostic = message.get("message")
    if not isinstance(diagnostic, dict):
        return
    rendered = diagnostic.get("rendered")
    if isinstance(rendered, str):
        sys.stderr.write(rendered)
        sys.stderr.flush()
