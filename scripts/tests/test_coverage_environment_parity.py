"""Parity contracts for coverage preparation and the shared coverage action."""

from __future__ import annotations

import argparse
import pathlib
import subprocess
import typing as typ

import pytest
import coverage_environment as env
import prepare_coverage_nested as prepare


@pytest.mark.parametrize(
    ("value", "expected"),
    [
        ("true", True),
        ("TRUE", True),
        ("1", True),
        ("yes", True),
        ("on", True),
        (" True ", True),
        ("false", False),
        ("FALSE", False),
        ("0", False),
        ("no", False),
        ("off", False),
        (" Off ", False),
    ],
)
def test_environment_flag_accepts_shared_action_spellings(
    value: str, expected: bool
) -> None:
    """Workflow boolean inputs use the shared coverage action's accepted spellings."""
    assert (
        env._environment_flag({"FLAG": value}, "FLAG", default=not expected) is expected
    )


def test_environment_flag_defaults_for_unset_and_blank_values() -> None:
    """Unset and blank inputs keep the declared default, matching ``_env_bool``."""
    assert env._environment_flag({}, "FLAG", default=True) is True
    assert env._environment_flag({}, "FLAG", default=False) is False
    assert env._environment_flag({"FLAG": ""}, "FLAG", default=True) is True
    assert env._environment_flag({"FLAG": "   "}, "FLAG", default=False) is False


def test_environment_flag_rejects_invalid_values_with_the_variable_name() -> None:
    """An invalid workflow input fails with the variable a caller must correct."""
    with pytest.raises(ValueError, match="COVERAGE_WITH_DEFAULT_FEATURES.*maybe"):
        env._environment_flag(
            {"COVERAGE_WITH_DEFAULT_FEATURES": "maybe"},
            "COVERAGE_WITH_DEFAULT_FEATURES",
            default=True,
        )


def test_coverage_inputs_read_the_shared_workflow_variables() -> None:
    """Preparation and the coverage action resolve the same feature selection."""
    assert env.coverage_inputs({}) == env.CoverageSelection(
        features="internal", with_default_features=True, use_cargo_nextest=False
    )
    custom = env.coverage_inputs(
        {
            "COVERAGE_FEATURES": "experimental",
            "COVERAGE_WITH_DEFAULT_FEATURES": "false",
            "COVERAGE_USE_CARGO_NEXTEST": "off",
        }
    )
    assert custom.features == "experimental"
    assert custom.with_default_features is False
    assert custom.use_cargo_nextest is False


def test_runner_environment_preserves_inherited_compiler_flags_and_wrappers() -> None:
    """Coverage preparation keeps inherited flags and the wrapped admission chain."""
    inherited = {
        "PATH": "/usr/bin",
        "RUSTFLAGS": "-D warnings -Zthreads=8 -Clink-arg=-fuse-ld=mold",
        "CARGO_ENCODED_RUSTFLAGS": "-D\u001fwarnings\u001f-Zthreads=8",
        "RUSTC_WRAPPER": "/bin/sccache",
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "cranelift",
        "CARGO_LLVM_COV_SHOW_ENV": "1",
        "CARGO_LLVM_COV_TARGET_DIR": "/stale-target",
        "CARGO_LLVM_COV_BUILD_DIR": "/stale-build",
        "UNRELATED": "keep",
    }
    coverage = {
        "RUSTC_WRAPPER": "/bin/cargo-llvm-cov",
        "__CARGO_LLVM_COV_RUSTC_WRAPPER": "1",
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING": "/bin/sccache",
        "CARGO_LLVM_COV": "1",
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "llvm",
    }

    combined = env.runner_environment(inherited, coverage)

    assert combined["RUSTFLAGS"] == inherited["RUSTFLAGS"]
    assert combined["CARGO_ENCODED_RUSTFLAGS"] == inherited["CARGO_ENCODED_RUSTFLAGS"]
    assert combined["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov"
    assert combined["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/sccache"
    assert combined["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm"
    assert combined["UNRELATED"] == "keep"
    for leaked in (*env.SHOW_ENV_LEAKS,):
        assert leaked not in combined, f"{leaked} must not reach the runner environment"


def test_runner_environment_unsets_profile_backends_when_no_override_exists() -> None:
    """The shared action removes backend overrides before applying its own."""
    combined = env.runner_environment(
        {
            "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "cranelift",
            "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "cranelift",
        },
        {},
    )

    assert "CARGO_PROFILE_DEV_CODEGEN_BACKEND" not in combined
    assert "CARGO_PROFILE_TEST_CODEGEN_BACKEND" not in combined


def test_build_coverage_environment_resolves_relative_target_and_profile(
    tmp_path: pathlib.Path,
) -> None:
    """A relative show-env target is resolved from the invocation directory."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[package]\nname = "podbot"\n', encoding="utf-8")
    printed = {
        "LLVM_PROFILE_FILE": "target/podbot-%p-%18m.profraw",
        "RUSTC_WRAPPER": "/bin/cargo-llvm-cov",
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING": "/bin/admission",
        "CARGO_LLVM_COV": "1",
        "CARGO_LLVM_COV_SHOW_ENV": "1",
        "CARGO_LLVM_COV_TARGET_DIR": "target",
        "CARGO_LLVM_COV_BUILD_DIR": "target",
    }

    build, target_directory = env.build_coverage_environment(
        printed, manifest, working_directory=tmp_path
    )

    assert target_directory == tmp_path / "target" / "llvm-cov-target"
    assert build["LLVM_PROFILE_FILE"] == str(target_directory / "podbot-%p-%m.profraw")
    assert build["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov"
    assert build["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/admission"
    assert "CARGO_LLVM_COV_TARGET_DIR" not in build
    assert "CARGO_LLVM_COV_BUILD_DIR" not in build
    assert "CARGO_LLVM_COV_SHOW_ENV" not in build


def test_build_coverage_environment_detects_cranelift_above_the_manifest(
    tmp_path: pathlib.Path,
) -> None:
    """Cranelift config in a parent workspace still selects the LLVM backend."""
    config_dir = tmp_path / ".cargo"
    config_dir.mkdir()
    (config_dir / "config.toml").write_text(
        '[profile.dev]\ncodegen-backend = "cranelift"\n', encoding="utf-8"
    )
    member = tmp_path / "crates" / "member"
    member.mkdir(parents=True)
    manifest = member / "Cargo.toml"
    manifest.write_text('[package]\nname = "member"\n', encoding="utf-8")

    build, _ = env.build_coverage_environment(
        {
            "CARGO_LLVM_COV_TARGET_DIR": str(tmp_path / "target"),
            "CARGO_LLVM_COV_BUILD_DIR": str(tmp_path / "target"),
        },
        manifest,
        working_directory=tmp_path,
    )

    assert build["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm"
    assert build["CARGO_PROFILE_TEST_CODEGEN_BACKEND"] == "llvm"


@pytest.mark.parametrize("value", ["0", "-1", "nan", "inf", "-inf", "abc", ""])
def test_coverage_timeout_rejects_non_positive_non_finite_and_text(
    value: str,
) -> None:
    """The preparation deadline is always a finite positive number of seconds."""
    with pytest.raises(argparse.ArgumentTypeError):
        prepare._positive_timeout(value)


def _fake_run(
    calls: list[dict[str, typ.Any]],
    show_env_output: str,
    *,
    show_env_status: int = 0,
    runner_status: int = 0,
):
    """Build a subprocess replacement that records show-env and runner calls."""

    def run(command, **options):
        """Record one subprocess call and return its configured outcome."""
        calls.append(
            {
                "command": list(command),
                "env": dict(options.get("env") or {}),
                "cwd": options.get("cwd"),
            }
        )
        if "show-env" in command:
            return subprocess.CompletedProcess(
                command,
                show_env_status,
                stdout=show_env_output if show_env_status == 0 else "",
                stderr="" if show_env_status == 0 else "show-env failed\n",
            )
        return subprocess.CompletedProcess(command, runner_status, stdout="", stderr="")

    return run


def test_prepare_main_preserves_compiler_flags_wrappers_and_profile(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Preparation exposes the same build inputs as the timed coverage action."""
    calls: list[dict[str, typ.Any]] = []
    show_env_output = "\n".join(
        [
            "LLVM_PROFILE_FILE='/work/target/podbot-%p-%18m.profraw'",
            "__CARGO_LLVM_COV_RUSTC_WRAPPER=1",
            "__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS="
            "'-C\u001finstrument-coverage\u001f--cfg=coverage\u001f"
            "--cfg=coverage_nightly'",
            "__CARGO_LLVM_COV_RUSTC_WRAPPER_CRATE_NAMES=podbot,podbot_tests",
            "RUSTC_WRAPPER=/bin/cargo-llvm-cov",
            "__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING=/bin/admission",
            "CARGO_LLVM_COV=1",
            "CARGO_LLVM_COV_SHOW_ENV=1",
            "CARGO_LLVM_COV_TARGET_DIR=/work/target",
            "CARGO_LLVM_COV_BUILD_DIR=/work/target",
        ]
    )
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        _fake_run(calls, show_env_output),
    )
    (tmp_path / "Cargo.toml").write_text(
        '[package]\nname = "podbot"\n', encoding="utf-8"
    )
    inherited = {
        "PATH": "/usr/bin",
        "CARGO": "cargo",
        "RUSTFLAGS": "-D warnings -Zthreads=8 -Clink-arg=-fuse-ld=mold",
        "CARGO_ENCODED_RUSTFLAGS": "-D\u001fwarnings",
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "cranelift",
        "CARGO_LLVM_COV_SHOW_ENV": "leak",
    }

    status = prepare.main(
        ["--manifest-path", "Cargo.toml"],
        environment=inherited,
        working_directory=tmp_path,
    )

    assert status == 0
    _, runner_call = calls
    runner_env = runner_call["env"]
    assert runner_env["RUSTFLAGS"] == inherited["RUSTFLAGS"]
    assert runner_env["CARGO_ENCODED_RUSTFLAGS"] == inherited["CARGO_ENCODED_RUSTFLAGS"]
    assert runner_env["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov"
    assert runner_env["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/admission"
    assert runner_env["__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS"] == (
        "-C\u001finstrument-coverage\u001f--cfg=coverage\u001f--cfg=coverage_nightly"
    )
    assert runner_env["LLVM_PROFILE_FILE"] == (
        "/work/target/llvm-cov-target/podbot-%p-%m.profraw"
    )
    assert runner_env["CARGO_LLVM_COV"] == "1"
    assert "CARGO_PROFILE_DEV_CODEGEN_BACKEND" not in runner_env
    for leaked in ("CARGO_LLVM_COV_SHOW_ENV", "CARGO_LLVM_COV_TARGET_DIR"):
        assert leaked not in runner_env
    arguments = runner_call["command"][runner_call["command"].index("--") + 1 :]
    assert arguments[:2] == ["--manifest-path", "Cargo.toml"]
    assert arguments[arguments.index("--target-dir") + 1] == (
        "/work/target/llvm-cov-target"
    )
    assert arguments[arguments.index("--tests")] == "--tests"
    assert arguments[arguments.index("--features") + 1] == "internal"


def test_prepare_main_rejects_invalid_input_before_running_cargo(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An invalid workflow boolean fails without invoking show-env or the runner."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(prepare.subprocess, "run", _fake_run(calls, ""))

    status = prepare.main(
        environment={
            "CARGO": "cargo",
            "COVERAGE_WITH_DEFAULT_FEATURES": "maybe",
        },
        working_directory=tmp_path,
    )

    assert status == 2
    assert calls == []
    assert "COVERAGE_WITH_DEFAULT_FEATURES" in capsys.readouterr().err
