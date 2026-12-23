"""Contracts for required nested-Cargo preparation through the test runner."""

from __future__ import annotations

import json
import pathlib
import typing as typ

import pytest
import test_runner
from conftest import RunnerExecutionHarness
from test_runner_cargo import RunnerCommandFailure
from test_runner_fixtures import FakeCargoConfiguration


@pytest.mark.parametrize(
    "selection",
    [
        ("--test", "compile_contract"),
        ("--no-default-features", "--test", "cli_feature_gating"),
    ],
    ids=["compile-contract", "no-default-cli-boundary"],
)
def test_preparation_runs_only_selected_nested_harness(
    runner_harness: RunnerExecutionHarness,
    selection: tuple[str, ...],
) -> None:
    """Preparation builds and executes only the selected nested harness."""
    environment = runner_harness.fake_environment()

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            *selection,
        ]
    )

    assert status == 0, "successful preparation must return success"
    commands = runner_harness.read_commands()
    assert len(commands) == 1, (
        "preparation must run exactly one nested Cargo build command"
    )
    assert "--no-run" in commands[0], "preparation builds the nested target first"
    assert commands[0][commands[0].index("--test") + 1] == selection[-1]
    assert pathlib.Path(environment["FAKE_TEST_ARGS"]).read_text() == "[]", (
        "the prepared harness must execute with the selected arguments"
    )


def test_preparation_forwards_filter_and_harness_arguments(
    runner_harness: RunnerExecutionHarness,
) -> None:
    """The focused overlap filter and libtest options reach preparation."""
    environment = runner_harness.fake_environment()

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            "--test",
            "compile_contract",
            "ui_children_use_isolated_scratch",
            "--",
            "--exact",
            "--test-threads=2",
        ]
    )

    assert status == 0, "focused preparation must succeed"
    invocation = json.loads(pathlib.Path(environment["FAKE_TEST_ARGS"]).read_text())
    assert invocation == [
        "ui_children_use_isolated_scratch",
        "--exact",
        "--test-threads=2",
    ], "preparation must forward the filter and libtest options unchanged"


def test_preparation_and_verification_share_nested_build_and_harness_arguments(
    runner_harness: RunnerExecutionHarness,
) -> None:
    """Preparation uses the same nested build and harness invocation as verification."""
    environment = runner_harness.fake_environment()
    arguments = (
        "--test",
        "compile_contract",
        "ui_children_use_isolated_scratch",
        "--",
        "--exact",
        "--test-threads=2",
    )
    preparation_status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            *arguments,
        ]
    )
    preparation_commands = runner_harness.read_commands()
    preparation_args = json.loads(
        pathlib.Path(environment["FAKE_TEST_ARGS"]).read_text()
    )

    verification_status = test_runner.main(
        ["--cargo", environment["FAKE_CARGO"], "--", *arguments]
    )
    verification_commands = runner_harness.read_commands()[len(preparation_commands) :]
    verification_args = json.loads(
        pathlib.Path(environment["FAKE_TEST_ARGS"]).read_text()
    )

    assert (preparation_status, verification_status) == (0, 0)
    assert preparation_commands == verification_commands, (
        "preparation and verification must issue the same nested Cargo build"
    )
    assert preparation_args == verification_args, (
        "preparation and verification must issue the same harness arguments"
    )


@pytest.mark.parametrize(
    ("selection", "harness_args"),
    [
        (("--test", "compile_contract"), ("--list",)),
        (("--test", "compile_contract"), ("--list=ignored",)),
        (("--no-run", "--test", "compile_contract"), ()),
        (("--example", "example_check"), ()),
        (("--doc",), ()),
    ],
    ids=["list", "attached-list", "no-run", "no-nested-target", "doc-only"],
)
def test_preparation_skips_plans_that_cannot_execute_fixtures(
    runner_harness: RunnerExecutionHarness,
    capsys: pytest.CaptureFixture[str],
    selection: tuple[str, ...],
    harness_args: tuple[str, ...],
) -> None:
    """Plans with no executable nested fixtures succeed without running harnesses."""
    environment = runner_harness.fake_environment()
    arguments = [*selection]
    if harness_args:
        arguments.extend(("--", *harness_args))

    status = test_runner.main(
        ["--cargo", environment["FAKE_CARGO"], "--prepare-nested", "--", *arguments]
    )

    assert status == 0, "a preparation no-op must exit successfully"
    assert runner_harness.read_commands() == [], (
        "skipped preparation must not build or execute a nested target"
    )
    output = capsys.readouterr().out
    assert "skipped" in output or "No nested-Cargo targets" in output, (
        "a skipped preparation must explain why no fixture ran"
    )


@pytest.mark.parametrize(
    ("configuration", "expected_status", "stage"),
    [
        (FakeCargoConfiguration(build_exit=19), 19, "stage=build"),
        (FakeCargoConfiguration(test_exit=17), 17, "stage=harness execution"),
    ],
    ids=["build-failure", "harness-failure"],
)
def test_preparation_failure_reports_stage_and_propagates_status(
    runner_harness: RunnerExecutionHarness,
    capsys: pytest.CaptureFixture[str],
    configuration: FakeCargoConfiguration,
    expected_status: int,
    stage: str,
) -> None:
    """Preparation failure names its phase, harness, stage and elapsed time."""
    environment = runner_harness.fake_environment(configuration)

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
    assert status == expected_status, "preparation must preserve the failing status"
    assert "preparation failed for podbot:compile_contract" in error
    assert stage in error, "the failing stage must be named"
    assert "after " in error and " with status " in error, (
        "the failure must report elapsed time and status"
    )


def test_preparation_timeout_propagates_without_starting_harness(
    runner_harness: RunnerExecutionHarness,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A stalled preparation is bounded and never reaches its harness."""
    environment = runner_harness.fake_environment()
    monkeypatch.setenv("FAKE_BUILD_SLEEP", "20")

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--timeout",
            "2",
            "--watch-interval",
            "0.1",
            "--",
            "--test",
            "compile_contract",
        ]
    )

    error = capsys.readouterr().err
    assert status == 124, "preparation timeout must preserve the timeout status"
    assert "preparation failed for podbot:compile_contract at stage=build" in error
    assert not pathlib.Path(environment["FAKE_TEST_ARGS"]).exists(), (
        "a timed-out build must not start its harness"
    )


@pytest.mark.parametrize("flag", ["--offline", "--frozen"])
def test_offline_preparation_failure_reports_remediation(
    runner_harness: RunnerExecutionHarness,
    capsys: pytest.CaptureFixture[str],
    flag: str,
) -> None:
    """Missing offline inputs explain the fetch command needed before retrying."""
    environment = runner_harness.fake_environment(FakeCargoConfiguration(build_exit=19))

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            flag,
            "--test",
            "compile_contract",
        ]
    )

    error = capsys.readouterr().err
    assert status == 19, "the build failure status must be preserved"
    assert "offline preparation failed" in error
    assert "cargo fetch --locked" in error


def test_locked_preparation_failure_does_not_claim_offline_failure(
    runner_harness: RunnerExecutionHarness,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A locked build can still fetch, so it gets no offline-only advice."""
    environment = runner_harness.fake_environment(FakeCargoConfiguration(build_exit=19))

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            "--locked",
            "--test",
            "compile_contract",
        ]
    )

    error = capsys.readouterr().err
    assert status == 19
    assert "cargo fetch --locked" not in error


def test_offline_harness_failure_does_not_claim_dependency_failure(
    runner_harness: RunnerExecutionHarness,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A fixture execution failure under --offline gets no prefetch advice."""
    environment = runner_harness.fake_environment(FakeCargoConfiguration(test_exit=17))

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            "--offline",
            "--test",
            "compile_contract",
        ]
    )

    error = capsys.readouterr().err
    assert status == 17
    assert "cargo fetch --locked" not in error


def test_offline_metadata_failure_reports_remediation(
    runner_harness: RunnerExecutionHarness,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Metadata resolution failure during offline preparation also advises fetch."""
    environment = runner_harness.fake_environment()

    def reject_metadata(*_args: object, **_kwargs: object) -> typ.NoReturn:
        """Raise the metadata failure the runner reports at its boundary."""
        raise RunnerCommandFailure(2, summary="cargo metadata exited with status 101")

    monkeypatch.setattr(test_runner, "load_cargo_metadata", reject_metadata)

    status = test_runner.main(
        [
            "--cargo",
            environment["FAKE_CARGO"],
            "--prepare-nested",
            "--",
            "--offline",
            "--test",
            "compile_contract",
        ]
    )

    error = capsys.readouterr().err
    assert status == 2
    assert "offline preparation failed" in error
    assert "cargo fetch --locked" in error


@pytest.mark.parametrize(
    ("arguments", "environment", "expected"),
    [
        (["--prepare-nested"], {}, 3600.0),
        (["--prepare-nested"], {"PODBOT_TEST_PREP_TIMEOUT": "11"}, 11.0),
        ([], {}, 1800.0),
        ([], {"PODBOT_TEST_TIMEOUT": "13"}, 13.0),
        (
            ["--prepare-nested", "--timeout", "42"],
            {"PODBOT_TEST_PREP_TIMEOUT": "11"},
            42.0,
        ),
    ],
    ids=["prep-default", "prep-fallback", "verify-default", "verify-fallback", "cli"],
)
def test_phase_specific_timeout_defaults(
    arguments: list[str],
    environment: dict[str, str],
    expected: float,
) -> None:
    """Preparation and verification resolve independent deadlines by phase."""
    parsed = test_runner._parse_arguments(arguments, environment)

    assert parsed.timeout == expected


def test_invalid_preparation_timeout_environment_is_a_parser_error(
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An invalid phase timeout names its environment variable and exits 2."""
    with pytest.raises(SystemExit) as exit_info:
        test_runner._parse_arguments(
            ["--prepare-nested"], {"PODBOT_TEST_PREP_TIMEOUT": "zero"}
        )

    error = capsys.readouterr().err
    assert exit_info.value.code == 2
    assert "PODBOT_TEST_PREP_TIMEOUT" in error
