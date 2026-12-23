"""Safety contracts for nested-Cargo preparation diagnostics."""

from __future__ import annotations

import sys
import typing as typ

import pytest
import test_runner
import test_runner_nested
from conftest import RunnerExecutionHarness
from test_runner_fixtures import FakeCargoConfiguration


def test_preparation_cannot_combine_with_supervise(
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Preparation is a phased mode and rejects unrelated command supervision."""
    with pytest.raises(SystemExit) as exit_info:
        test_runner._parse_arguments(["--prepare-nested", "--supervise"], {})

    error = capsys.readouterr().err
    assert exit_info.value.code == 2
    assert "--prepare-nested cannot be combined with --supervise" in error


def test_preparation_stage_report_redacts_environment_secrets(
    runner_harness: RunnerExecutionHarness,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Stage diagnostics pass through the runner's redaction boundary."""
    secret = "preparation-secret-value"
    environment = runner_harness.fake_environment(FakeCargoConfiguration(build_exit=19))
    monkeypatch.setenv("PODBOT_SECRET_TOKEN", secret)
    original = test_runner_nested._report_stage_failure

    def report_with_secret(context: typ.Any, *args: typ.Any, **kwargs: typ.Any) -> None:
        """Add the known secret to the message before the real redactor runs."""
        original(context, *args, **kwargs)
        print(
            "test runner: "
            + test_runner_nested.redact_diagnostic_text(
                f"secret={secret}", context.environment
            ),
            file=sys.stderr,
        )

    monkeypatch.setattr(test_runner_nested, "_report_stage_failure", report_with_secret)

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            "--test",
            "compile_contract",
        ]
    )

    error = capsys.readouterr().err
    assert status == 19
    assert secret not in error, "known environment secrets must not reach stderr"
    assert "secret=<redacted>" in error, "the redactor must preserve the field label"
