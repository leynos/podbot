"""Entry-point contracts for coverage-environment nested preparation."""

from __future__ import annotations

import pathlib
import typing as typ

import prepare_coverage_nested as prepare
import pytest
from conftest import fake_coverage_runner, fake_coverage_show_env

_SHOW_ENV_OUTPUT = (
    "LLVM_PROFILE_FILE='/work/target/podbot-%p-%18m.profraw'\n"
    "RUSTC_WRAPPER=/bin/cargo-llvm-cov\n"
    "CARGO_LLVM_COV=1\n"
    "CARGO_LLVM_COV_SHOW_ENV=1\n"
    "CARGO_LLVM_COV_TARGET_DIR=/work/target\n"
    "CARGO_LLVM_COV_BUILD_DIR=/work/target\n"
    "CARGO_PROFILE_DEV_CODEGEN_BACKEND=cranelift\n"
)


def _assert_show_env_call(
    show_env_call: dict[str, typ.Any], tmp_path: pathlib.Path
) -> float:
    """Verify the show-env invocation and return its remaining preparation budget."""
    assert show_env_call["command"] == [
        "cargo",
        "llvm-cov",
        "show-env",
        "--manifest-path",
        "Cargo.toml",
    ], "show-env must inspect the shared manifest"
    assert show_env_call["cwd"] == tmp_path, (
        "show-env must run from the invocation directory"
    )
    timeout = show_env_call["timeout"]
    assert 0 < timeout <= 3600, "show-env must inherit the preparation budget"
    assert "CARGO_LLVM_COV_SHOW_ENV" not in show_env_call["env"], (
        "show-env must not inherit a leak-only variable"
    )
    return timeout


def _assert_runner_call(
    runner_call: dict[str, typ.Any], show_env_timeout: float
) -> None:
    """Verify the prepared runner command, deadline, selection and environment."""
    command = runner_call["command"]
    assert command[:3] == [
        prepare.sys.executable,
        str(prepare.RUNNER_SCRIPT),
        "--cargo",
    ], "the runner must receive the configured Cargo command"
    assert "--prepare-nested" in command, "the runner must run in preparation mode"
    runner_timeout = float(command[command.index("--timeout") + 1])
    assert runner_timeout <= show_env_timeout + 0.001, (
        "the runner must receive only the budget left after show-env"
    )
    arguments = command[command.index("--") + 1 :]
    assert "--tests" in arguments and "--features" in arguments, (
        "the runner must receive the coverage selection"
    )
    assert (
        arguments[arguments.index("--target-dir") + 1] == "/work/target/llvm-cov-target"
    ), "the runner must use the effective coverage target directory"
    runner_env = runner_call["env"]
    assert (
        runner_env["LLVM_PROFILE_FILE"]
        == "/work/target/llvm-cov-target/podbot-%p-%m.profraw"
    ), "the runner profile path must match the normalized coverage environment"
    assert runner_env["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov", (
        "the runner must use cargo-llvm-cov's wrapper"
    )
    assert runner_env["CARGO_LLVM_COV"] == "1", (
        "the runner must see the coverage marker"
    )
    assert runner_env["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm", (
        "Cranelift must be overridden for coverage"
    )
    assert "CARGO_LLVM_COV_TARGET_DIR" not in runner_env, (
        "show-env directory leaks must not reach the runner"
    )
    assert "CARGO_LLVM_COV_SHOW_ENV" not in runner_env, (
        "show-env leaks must not reach the runner"
    )


def test_main_prepares_in_coverage_environment(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Preparation invokes show-env, then the runner with normalized coverage env."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, _SHOW_ENV_OUTPUT, show_env_status=0),
    )
    monkeypatch.setattr(
        prepare, "_run_runner", fake_coverage_runner(calls, runner_status=0)
    )
    (tmp_path / "Cargo.toml").write_text(
        '[package]\nname = "podbot"\n[profile.dev]\ncodegen-backend = "cranelift"\n',
        encoding="utf-8",
    )
    inherited = {
        "PATH": "/usr/bin",
        "CARGO": "cargo",
        "RUSTC_WRAPPER": "/bin/sccache",
        "CARGO_LLVM_COV_SHOW_ENV": "leak",
    }

    status = prepare.main(
        ["--manifest-path", "Cargo.toml"],
        environment=inherited,
        working_directory=tmp_path,
    )

    assert status == 0, "coverage preparation must succeed"
    show_env_call, runner_call = calls
    show_env_timeout = _assert_show_env_call(show_env_call, tmp_path)
    _assert_runner_call(runner_call, show_env_timeout)
    assert "prepared under /work/target/llvm-cov-target" in capsys.readouterr().out, (
        "success must name the prepared target directory"
    )


def test_main_rejects_inherited_build_directory_override(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An inherited build directory would diverge from the action and is refused."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, _SHOW_ENV_OUTPUT, show_env_status=0),
    )
    monkeypatch.setattr(
        prepare, "_run_runner", fake_coverage_runner(calls, runner_status=0)
    )

    status = prepare.main(
        environment={"CARGO_BUILD_BUILD_DIR": "/elsewhere"},
        working_directory=tmp_path,
    )

    assert status == 2, "an unsupported inherited build directory must fail"
    assert not calls, "preflight rejection must not invoke Cargo or the runner"
    assert "CARGO_BUILD_BUILD_DIR" in capsys.readouterr().err, (
        "the error must name the incompatible variable"
    )


def test_main_propagates_show_env_failure(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """A failed show-env stops before the runner starts."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, _SHOW_ENV_OUTPUT, show_env_status=7),
    )
    monkeypatch.setattr(
        prepare, "_run_runner", fake_coverage_runner(calls, runner_status=0)
    )

    status = prepare.main(environment={"CARGO": "cargo"}, working_directory=tmp_path)

    assert status == 2, "a show-env failure must fail preparation"
    assert len(calls) == 1, "the runner must not start after show-env fails"
    error = capsys.readouterr().err
    assert "show-env failed" in error, "show-env stderr must be preserved"
    assert "exited with status 7" in error, "the failure must report its status"


def test_main_propagates_runner_failure(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A failed preparation returns the runner's status unchanged."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, _SHOW_ENV_OUTPUT, show_env_status=0),
    )
    monkeypatch.setattr(
        prepare, "_run_runner", fake_coverage_runner(calls, runner_status=124)
    )

    status = prepare.main(environment={"CARGO": "cargo"}, working_directory=tmp_path)

    assert status == 124, "the runner's timeout status must be preserved"


@pytest.mark.parametrize(
    "case",
    [
        ((), {}, 3600.0),
        ((), {"PODBOT_TEST_PREP_TIMEOUT": "17"}, 17.0),
        (("--timeout", "9"), {"PODBOT_TEST_PREP_TIMEOUT": "17"}, 9.0),
    ],
    ids=["default", "environment", "cli-precedence"],
)
def test_main_uses_cli_or_environment_preparation_timeout(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    case: tuple[tuple[str, ...], dict[str, str], float],
) -> None:
    """CLI timeout wins over the environment fallback and the 3600 default."""
    arguments, environment, expected_timeout = case
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, _SHOW_ENV_OUTPUT, show_env_status=0),
    )
    monkeypatch.setattr(
        prepare, "_run_runner", fake_coverage_runner(calls, runner_status=0)
    )
    inherited = {"CARGO": "cargo", **environment}

    status = prepare.main(
        list(arguments), environment=inherited, working_directory=tmp_path
    )

    assert status == 0, "preparation must succeed with a resolved timeout"
    show_env_call, runner_call = calls
    assert expected_timeout - 5.0 <= show_env_call["timeout"] <= expected_timeout, (
        "show-env must receive the resolved preparation budget"
    )
    assert (
        expected_timeout - 5.0
        <= runner_call["timeout"]
        <= show_env_call["timeout"] + 0.001
    ), "the runner must receive only time left by show-env"


def test_main_rejects_invalid_environment_timeout(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An invalid environment fallback fails before invoking Cargo."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, _SHOW_ENV_OUTPUT, show_env_status=0),
    )

    status = prepare.main(
        environment={"CARGO": "cargo", "PODBOT_TEST_PREP_TIMEOUT": "zero"},
        working_directory=tmp_path,
    )

    assert status == 2, "an invalid timeout must fail as a configuration error"
    assert not calls, "invalid timeout must stop before running Cargo"
    assert "PODBOT_TEST_PREP_TIMEOUT" in capsys.readouterr().err, (
        "the error must name the invalid environment variable"
    )
