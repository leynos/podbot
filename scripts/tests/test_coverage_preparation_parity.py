"""Parity contracts for the coverage preparation entry point."""

from __future__ import annotations

import pathlib
import typing as typ

import prepare_coverage_nested as prepare
import pytest
from conftest import fake_coverage_runner, fake_coverage_show_env


def _assert_environment_parity(
    runner_env: dict[str, str], inherited: dict[str, str]
) -> None:
    """Verify the runner sees the coverage action's normalized environment."""
    assert runner_env["RUSTFLAGS"] == inherited["RUSTFLAGS"], (
        "the runner must preserve inherited RUSTFLAGS"
    )
    assert (
        runner_env["CARGO_ENCODED_RUSTFLAGS"] == inherited["CARGO_ENCODED_RUSTFLAGS"]
    ), "the runner must preserve encoded compiler flags"
    assert runner_env["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov", (
        "the runner must use the coverage wrapper"
    )
    assert (
        runner_env["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/admission"
    ), "the runner must retain the wrapped admission chain"
    assert runner_env["__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS"] == (
        "-C\x1finstrument-coverage\x1f--cfg=coverage\x1f--cfg=coverage_nightly"
    ), "the runner must receive the coverage wrapper's encoded flags"
    assert runner_env["LLVM_PROFILE_FILE"] == (
        "/work/target/llvm-cov-target/podbot-%p-%m.profraw"
    ), "the runner profile path must match the coverage action's normalized path"
    assert runner_env["CARGO_LLVM_COV"] == "1", (
        "the runner must see the coverage environment marker"
    )
    assert "CARGO_PROFILE_DEV_CODEGEN_BACKEND" not in runner_env, (
        "Cranelift backend overrides must not reach coverage"
    )
    for leaked in ("CARGO_LLVM_COV_SHOW_ENV", "CARGO_LLVM_COV_TARGET_DIR"):
        assert leaked not in runner_env, f"{leaked} must not reach the runner"


def _assert_argument_parity(command: list[str]) -> None:
    """Verify the runner receives the action's manifest, target and selection."""
    arguments = command[command.index("--") + 1 :]
    assert arguments[:2] == ["--manifest-path", "Cargo.toml"], (
        "the manifest path must be forwarded first"
    )
    assert arguments[arguments.index("--target-dir") + 1] == (
        "/work/target/llvm-cov-target"
    ), "the effective coverage target directory must be forwarded"
    assert arguments[arguments.index("--tests")] == "--tests", (
        "the runner must select test targets"
    )
    assert arguments[arguments.index("--features") + 1] == "internal", (
        "the runner must select the coverage features"
    )


def test_prepare_main_preserves_compiler_flags_wrappers_and_profile(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Preparation exposes the same build inputs as the timed coverage action."""
    calls: list[dict[str, typ.Any]] = []
    show_env_output = (
        "LLVM_PROFILE_FILE='/work/target/podbot-%p-%18m.profraw'\n"
        "__CARGO_LLVM_COV_RUSTC_WRAPPER=1\n"
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS="
        "'-C\x1finstrument-coverage\x1f--cfg=coverage\x1f"
        "--cfg=coverage_nightly'\n"
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_CRATE_NAMES=podbot,podbot_tests\n"
        "RUSTC_WRAPPER=/bin/cargo-llvm-cov\n"
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING=/bin/admission\n"
        "CARGO_LLVM_COV=1\n"
        "CARGO_LLVM_COV_SHOW_ENV=1\n"
        "CARGO_LLVM_COV_TARGET_DIR=/work/target\n"
        "CARGO_LLVM_COV_BUILD_DIR=/work/target"
    )
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        fake_coverage_show_env(calls, show_env_output),
    )
    monkeypatch.setattr(prepare, "_run_runner", fake_coverage_runner(calls))
    (tmp_path / "Cargo.toml").write_text(
        '[package]\nname = "podbot"\n', encoding="utf-8"
    )
    inherited = {
        "PATH": "/usr/bin",
        "CARGO": "cargo",
        "RUSTFLAGS": "-D warnings -Zthreads=8 -Clink-arg=-fuse-ld=mold",
        "CARGO_ENCODED_RUSTFLAGS": "-D\x1fwarnings",
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "cranelift",
        "CARGO_LLVM_COV_SHOW_ENV": "leak",
    }

    status = prepare.main(
        ["--manifest-path", "Cargo.toml"],
        environment=inherited,
        working_directory=tmp_path,
    )

    assert status == 0, "preparation must succeed for a valid coverage environment"
    _, runner_call = calls
    _assert_environment_parity(runner_call["env"], inherited)
    _assert_argument_parity(runner_call["command"])


def test_prepare_main_rejects_invalid_input_before_running_cargo(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An invalid workflow boolean fails without invoking show-env or the runner."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(prepare.subprocess, "run", fake_coverage_show_env(calls, ""))
    monkeypatch.setattr(prepare, "_run_runner", fake_coverage_runner(calls))

    status = prepare.main(
        environment={
            "CARGO": "cargo",
            "COVERAGE_WITH_DEFAULT_FEATURES": "maybe",
        },
        working_directory=tmp_path,
    )

    assert status == 2, "invalid coverage inputs must fail as configuration errors"
    assert calls == [], "invalid inputs must stop before running Cargo or the runner"
    assert "COVERAGE_WITH_DEFAULT_FEATURES" in capsys.readouterr().err, (
        "the error must name the invalid workflow variable"
    )
