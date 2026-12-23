"""Safety contracts for nested-Cargo preparation diagnostics."""

from __future__ import annotations

import pytest
import test_runner
from conftest import RunnerExecutionHarness
from test_runner_fixtures import FakeCargoConfiguration


def test_preparation_cannot_combine_with_supervise(
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Preparation is a phased mode and rejects unrelated command supervision."""
    with pytest.raises(SystemExit) as exit_info:
        test_runner._parse_arguments(["--prepare-nested", "--supervise"], {})

    error = capsys.readouterr().err
    assert exit_info.value.code == 2, "invalid phase combinations must exit 2"
    assert "--prepare-nested cannot be combined with --supervise" in error, (
        "the parser must explain the rejected phase combination"
    )


def test_preparation_stage_report_redacts_environment_secrets(
    runner_harness: RunnerExecutionHarness,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Production stage diagnostics redact configured environment secrets."""
    secret = "preparation failed for podbot:compile_contract"
    environment = runner_harness.fake_environment(FakeCargoConfiguration(build_exit=19))
    monkeypatch.setenv("PODBOT_SECRET_TOKEN", secret)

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
    assert status == 19, "the preparation build status must propagate unchanged"
    assert secret not in error, "configured environment secrets must not reach stderr"
    assert "<redacted>" in error, "the production report must mark redacted text"
    assert "at stage=build" in error, (
        "redaction must preserve the actionable failing stage"
    )
