"""Deadline and signal lifecycle contracts for coverage preparation."""

from __future__ import annotations

import collections.abc as cabc
import pathlib
import subprocess
import typing as typ

import prepare_coverage_nested as prepare
import pytest


def test_show_env_timeout_returns_124_without_starting_runner(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A stalled show-env consumes only its share of the preparation deadline."""
    calls: list[dict[str, typ.Any]] = []

    def time_out(
        command: list[str], **options: typ.Any
    ) -> subprocess.CompletedProcess[str]:
        """Record the bounded deadline and raise the timeout it represents."""
        timeout = options.get("timeout")
        calls.append({"command": list(command), "timeout": timeout})
        raise subprocess.TimeoutExpired(command, timeout or 0)

    def reject_runner(*_args: object, **_kwargs: object) -> int:
        """Fail if the runner starts after show-env already timed out."""
        raise AssertionError("the runner must not start after a show-env timeout")

    monkeypatch.setattr(prepare.subprocess, "run", time_out)
    monkeypatch.setattr(prepare, "_run_runner", reject_runner)

    status = prepare.main(
        ["--timeout", "5"],
        environment={"CARGO": "cargo"},
        working_directory=tmp_path,
    )

    error = capsys.readouterr().err
    assert status == 124, "a show-env timeout must preserve status 124"
    assert len(calls) == 1, "show-env must be invoked once with a bounded timeout"
    assert 0 < calls[0]["timeout"] <= 5, (
        "show-env must receive the remaining preparation budget"
    )
    assert "did not finish within the preparation deadline" in error, (
        "the timeout must explain which preparation step stalled"
    )


def _context(tmp_path: pathlib.Path, *, deadline: float) -> prepare._PreparationContext:
    """Return a context carrying the explicit deadline used by one test."""
    return prepare._PreparationContext(
        pathlib.Path("Cargo.toml"),
        tmp_path / "Cargo.toml",
        {},
        tmp_path,
        ("cargo",),
        deadline,
    )


def test_remaining_timeout_reports_expiry_with_status_124(
    tmp_path: pathlib.Path,
) -> None:
    """An exhausted deadline prevents later preparation stages from starting."""
    context = _context(tmp_path, deadline=0.0)

    with pytest.raises(prepare._PreparationFailure) as failure:
        prepare._remaining_timeout(context, "the preparation runner")

    assert failure.value.status == 124, "deadline expiry must use timeout status 124"
    assert "expired before the preparation runner" in str(failure.value), (
        "the timeout must name the stage that could not start"
    )


class _TimedOutProcess:
    """Fake runner whose waits exceed the deadlines configured by one test."""

    def __init__(self, *, ignore_termination: bool = False) -> None:
        """Record whether graceful termination should also time out."""
        self.terminated = False
        self.killed = False
        self.wait_timeouts: list[float | None] = []
        self.ignore_termination = ignore_termination

    def poll(self) -> None:
        """Report the runner as still active."""

    def wait(self, timeout: float | None = None) -> int:
        """Raise for the outer and forced waits, then report clean reaping."""
        self.wait_timeouts.append(timeout)
        should_time_out = len(self.wait_timeouts) == 1 or (
            self.ignore_termination and len(self.wait_timeouts) == 2
        )
        if should_time_out:
            raise subprocess.TimeoutExpired("runner", timeout or 0)
        return 0

    def terminate(self) -> None:
        """Record graceful termination of the runner."""
        self.terminated = True

    def kill(self) -> None:
        """Record forced termination of the runner."""
        self.killed = True


@pytest.mark.parametrize(
    "ignore_termination",
    [False, True],
    ids=["graceful-termination", "kill-escalation"],
)
def test_outer_runner_timeout_terminates_and_reports_status_124(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    ignore_termination: bool,
) -> None:
    """A runner outliving its budget is terminated and returns timeout status."""
    process = _TimedOutProcess(ignore_termination=ignore_termination)
    signal_calls: list[tuple[int, object]] = []
    previous_handler = object()

    def record_signal(signum: int, handler: object) -> object:
        """Record handler installation and return the sentinel previous handler."""
        signal_calls.append((signum, handler))
        return previous_handler

    monkeypatch.setattr(prepare.signal, "getsignal", lambda _signum: previous_handler)
    monkeypatch.setattr(prepare.signal, "signal", record_signal)
    monkeypatch.setattr(
        prepare.subprocess,
        "Popen",
        lambda *_args, **_kwargs: process,
    )

    with pytest.raises(prepare._PreparationFailure) as failure:
        prepare._run_runner(["runner"], _context(tmp_path, deadline=20.0), 10.0, {})

    assert failure.value.status == 124, "an outer timeout must use status 124"
    assert process.terminated, "an expired runner must be asked to stop"
    assert process.killed is ignore_termination, (
        "the wrapper kills the runner only when termination wait times out"
    )
    expected_timeouts = [
        10.0 + prepare.RUNNER_EXIT_GRACE,
        prepare.RUNNER_TERMINATE_GRACE,
    ]
    if ignore_termination:
        expected_timeouts.append(None)
    assert process.wait_timeouts == expected_timeouts, (
        "the wrapper must bound both the runner deadline and termination wait"
    )
    assert signal_calls[-1] == (prepare.signal.SIGTERM, previous_handler), (
        "the wrapper must restore the previous SIGTERM handler"
    )


class _SignalledProcess:
    """Fake runner that invokes the wrapper's SIGTERM handler during wait."""

    def __init__(self, handler: cabc.Callable[[int, object | None], None]) -> None:
        """Store the handler the wrapper installs and record signals."""
        self.handler = handler
        self.signals: list[int] = []
        self.waited = False

    def poll(self) -> None:
        """Report the runner as still active until it is signalled."""
        return None

    def send_signal(self, signum: int) -> None:
        """Record the signal forwarded by the wrapper."""
        self.signals.append(signum)

    def wait(self, timeout: float | None = None) -> int:
        """Deliver SIGTERM to the wrapper handler, then finish waiting."""
        self.handler(prepare.signal.SIGTERM, None)
        self.waited = True
        return 0


def test_wrapper_sigterm_is_forwarded_and_awaited(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A wrapper-only SIGTERM reaches the runner before the wrapper returns."""
    handlers: dict[int, cabc.Callable[[int, object | None], None]] = {}
    previous_handler = object()
    processes: list[_SignalledProcess] = []

    def record_signal(signum: int, handler: object) -> object:
        """Capture the installed handler and report the previous one."""
        if callable(handler):
            handlers[signum] = handler
        return previous_handler

    def spawn(*_args: object, **_kwargs: object) -> _SignalledProcess:
        """Create a process bound to the wrapper's newly installed handler."""
        process = _SignalledProcess(handlers[prepare.signal.SIGTERM])
        processes.append(process)
        return process

    monkeypatch.setattr(prepare.signal, "getsignal", lambda _signum: previous_handler)
    monkeypatch.setattr(prepare.signal, "signal", record_signal)
    monkeypatch.setattr(prepare.subprocess, "Popen", spawn)

    status = prepare._run_runner(
        ["runner"], _context(tmp_path, deadline=20.0), 10.0, {}
    )

    process = processes[0]
    assert status == 0, "the wrapper must preserve the runner's exit status"
    assert process.signals == [prepare.signal.SIGTERM], (
        "SIGTERM sent only to the wrapper must be forwarded to the runner"
    )
    assert process.waited, "the wrapper must wait for the runner to finish cleanup"
