"""Contracts for Podbot's coverage-environment nested preparation."""

from __future__ import annotations

import pathlib
import subprocess
import typing as typ

import pytest
import coverage_environment as env
import prepare_coverage_nested as prepare


def test_parse_show_env_reads_shell_quoted_values() -> None:
    """show-env values preserve quoted spaces and encoded wrapper flags."""
    output = (
        "info: cargo-llvm-cov currently setting cfg(coverage)\n"
        "LLVM_PROFILE_FILE='/target/podbot-%p-%18m.profraw'\n"
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS='-C\x1finstrument-coverage\x1f--cfg=coverage'\n"
        "RUSTC_WRAPPER=/bin/cargo-llvm-cov\n"
        "not a pair\n"
    )

    parsed = env.parse_show_env(output)

    assert parsed["LLVM_PROFILE_FILE"] == "/target/podbot-%p-%18m.profraw"
    assert parsed["__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS"] == (
        "-C\x1finstrument-coverage\x1f--cfg=coverage"
    )
    assert parsed["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov"
    assert "info: cargo-llvm-cov currently setting cfg(coverage)" not in parsed


def test_parse_show_env_rejects_unbalanced_quotes() -> None:
    """An unparsable value names the key printed by show-env."""
    with pytest.raises(ValueError, match="RUSTC_WRAPPER"):
        env.parse_show_env("RUSTC_WRAPPER='unterminated\n")


@pytest.mark.parametrize(
    ("profile_name", "expected"),
    [
        ("podbot-%p-%18m.profraw", "podbot-%p-%m.profraw"),
        ("podbot-%p-%32m.profraw", "podbot-%p-%m.profraw"),
        ("podbot-%p-%m.profraw", "podbot-%p-%m.profraw"),
        ("podbot-%p.profraw", "podbot-%p.profraw"),
    ],
)
def test_profile_names_use_plain_libtest_signature(
    profile_name: str, expected: str
) -> None:
    """Any thread-count signature becomes plain libtest's ``%m``."""
    assert env.normalize_profile_name(profile_name) == expected


def test_build_coverage_environment_matches_action_normalization(
    tmp_path: pathlib.Path,
) -> None:
    """Target dir, profile path, leaks and effective directories are normalized."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[package]\nname = "podbot"\n', encoding="utf-8")
    printed = {
        "LLVM_PROFILE_FILE": str(tmp_path / "target/podbot-%p-%18m.profraw"),
        "RUSTC_WRAPPER": "/bin/cargo-llvm-cov",
        "CARGO_LLVM_COV": "1",
        "CARGO_LLVM_COV_SHOW_ENV": "1",
        "CARGO_LLVM_COV_TARGET_DIR": str(tmp_path / "target"),
        "CARGO_LLVM_COV_BUILD_DIR": str(tmp_path / "target"),
        "__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING": "/bin/admission",
    }

    build, target_directory = env.build_coverage_environment(
        printed, manifest, working_directory=tmp_path
    )

    assert target_directory == tmp_path / "target" / "llvm-cov-target"
    assert build["LLVM_PROFILE_FILE"] == str(
        tmp_path / "target/llvm-cov-target/podbot-%p-%m.profraw"
    )
    assert build["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov"
    assert build["CARGO_LLVM_COV"] == "1"
    assert build["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/admission"
    for leaked in env.SHOW_ENV_LEAKS:
        assert leaked not in build, f"{leaked} must not reach the build environment"


def test_build_coverage_environment_rejects_separate_build_directory(
    tmp_path: pathlib.Path,
) -> None:
    """A separate build.build-dir is refused like the shared action."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[package]\nname = "podbot"\n', encoding="utf-8")
    printed = {
        "CARGO_LLVM_COV_TARGET_DIR": str(tmp_path / "target"),
        "CARGO_LLVM_COV_BUILD_DIR": str(tmp_path / "build"),
    }

    with pytest.raises(ValueError, match="build.build-dir"):
        env.build_coverage_environment(printed, manifest)


def test_runner_environment_unsets_leaks_and_profile_backends() -> None:
    """Inherited leaks and backend overrides are replaced by coverage values."""
    inherited = {
        "PATH": "/usr/bin",
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "cranelift",
        "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "cranelift",
        "CARGO_LLVM_COV_TARGET_DIR": "/old",
        "SHOW_ENV_ONLY": "keep",
    }
    coverage = {
        "CARGO_LLVM_COV": "1",
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "llvm",
        "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "llvm",
    }

    combined = env.runner_environment(inherited, coverage)

    assert combined["CARGO_LLVM_COV"] == "1"
    assert combined["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm"
    assert combined["CARGO_PROFILE_TEST_CODEGEN_BACKEND"] == "llvm"
    assert "CARGO_LLVM_COV_TARGET_DIR" not in combined
    assert combined["SHOW_ENV_ONLY"] == "keep"


def test_backend_overrides_detect_cranelift_in_config(tmp_path: pathlib.Path) -> None:
    """Cranelift configuration forces LLVM for coverage profiles."""
    config_dir = tmp_path / ".cargo"
    config_dir.mkdir()
    (config_dir / "config.toml").write_text(
        '[profile.dev]\ncodegen-backend = "cranelift"\n', encoding="utf-8"
    )
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[package]\nname = "podbot"\n', encoding="utf-8")

    assert env.coverage_backend_overrides(manifest) == {
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "llvm",
        "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "llvm",
    }


def test_backend_overrides_detect_cranelift_in_manifest(
    tmp_path: pathlib.Path,
) -> None:
    """A manifest profile can select Cranelift without a Cargo config."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text(
        '[package]\nname = "podbot"\n[profile.test]\ncodegen-backend = "cranelift"\n',
        encoding="utf-8",
    )

    assert env.coverage_backend_overrides(manifest) == {
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "llvm",
        "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "llvm",
    }


def test_backend_overrides_are_empty_without_cranelift(tmp_path: pathlib.Path) -> None:
    """Ordinary projects keep the inherited backend selection."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text(
        '[package]\nname = "podbot"\n[profile.dev]\ndebug = 0\n', encoding="utf-8"
    )

    assert env.coverage_backend_overrides(manifest) == {}


def test_selection_arguments_match_coverage_action_defaults() -> None:
    """The prep selection is --tests with internal and default features."""
    assert env.selection_arguments(
        env.COVERAGE_FEATURES,
        with_default_features=env.COVERAGE_WITH_DEFAULT_FEATURES,
        use_cargo_nextest=env.COVERAGE_USE_CARGO_NEXTEST,
    ) == ["--tests", "--features", "internal"]
    assert env.COVERAGE_FEATURES == "internal"
    assert env.COVERAGE_WITH_DEFAULT_FEATURES is True
    assert env.COVERAGE_USE_CARGO_NEXTEST is False


def test_selection_arguments_reject_nextest() -> None:
    """Plain libtest is the only supported preparation selection."""
    with pytest.raises(ValueError, match="plain libtest"):
        env.selection_arguments(
            "internal", with_default_features=True, use_cargo_nextest=True
        )


def test_runner_arguments_keep_action_target_directory_effective() -> None:
    """The runner receives the coverage features and effective target directory."""
    manifest = pathlib.Path("Cargo.toml")
    target = pathlib.Path("/workspace/target/llvm-cov-target")

    arguments = env.runner_arguments(manifest, target)

    assert arguments[arguments.index("--manifest-path") + 1] == "Cargo.toml"
    assert arguments[arguments.index("--workspace") + 1] == "--target-dir"
    assert arguments[arguments.index("--target-dir") + 1] == str(target)
    assert arguments.count("--tests") == 1
    assert arguments[arguments.index("--features") + 1] == "internal"


def _fake_run(
    calls: list[dict[str, typ.Any]],
    show_env_status: int,
    runner_status: int,
):
    """Build a subprocess.run replacement that records both invocations."""

    def run(command, **options):
        """Record one subprocess call and return its configured outcome."""
        env = options.get("env", {})
        cwd = options.get("cwd")
        calls.append({"command": list(command), "env": dict(env or {}), "cwd": cwd})
        is_show_env = "show-env" in command
        if is_show_env:
            return subprocess.CompletedProcess(
                command,
                show_env_status,
                stdout=(
                    "LLVM_PROFILE_FILE='/work/target/podbot-%p-%18m.profraw'\n"
                    "RUSTC_WRAPPER=/bin/cargo-llvm-cov\n"
                    "CARGO_LLVM_COV=1\n"
                    "CARGO_LLVM_COV_SHOW_ENV=1\n"
                    "CARGO_LLVM_COV_TARGET_DIR=/work/target\n"
                    "CARGO_LLVM_COV_BUILD_DIR=/work/target\n"
                    "CARGO_PROFILE_DEV_CODEGEN_BACKEND=cranelift\n"
                )
                if show_env_status == 0
                else "",
                stderr="" if show_env_status == 0 else "show-env failed\n",
            )
        return subprocess.CompletedProcess(
            command,
            runner_status,
            stdout="",
            stderr="",
        )

    return run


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
        _fake_run(calls, show_env_status=0, runner_status=0),
    )
    (tmp_path / "Cargo.toml").write_text(
        '[package]\nname = "podbot"\n[profile.dev]\ncodegen-backend = "cranelift"\n',
        encoding="utf-8",
    )
    inherited = {
        "PATH": "/usr/bin",
        "CARGO": "cargo",
        "RUSTC_WRAPPER": "/bin/sccache",
    }

    status = prepare.main(
        ["--manifest-path", "Cargo.toml"],
        environment=inherited,
        working_directory=tmp_path,
    )

    assert status == 0
    show_env_call, runner_call = calls
    assert show_env_call["command"] == [
        "cargo",
        "llvm-cov",
        "show-env",
        "--manifest-path",
        "Cargo.toml",
    ]
    assert show_env_call["cwd"] == tmp_path
    assert "CARGO_LLVM_COV_TARGET_DIR" not in show_env_call["env"]
    assert runner_call["command"][:3] == [
        prepare.sys.executable,
        str(prepare.RUNNER_SCRIPT),
        "--cargo",
    ]
    assert "--prepare-nested" in runner_call["command"]
    assert (
        runner_call["command"][runner_call["command"].index("--timeout") + 1] == "3600"
    )
    arguments = runner_call["command"][runner_call["command"].index("--") + 1 :]
    assert "--tests" in arguments and "--features" in arguments
    assert (
        arguments[arguments.index("--target-dir") + 1] == "/work/target/llvm-cov-target"
    )
    runner_env = runner_call["env"]
    assert (
        runner_env["LLVM_PROFILE_FILE"]
        == "/work/target/llvm-cov-target/podbot-%p-%m.profraw"
    )
    assert runner_env["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov"
    assert runner_env["CARGO_LLVM_COV"] == "1"
    assert runner_env["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm"
    assert "CARGO_LLVM_COV_TARGET_DIR" not in runner_env
    assert "CARGO_LLVM_COV_SHOW_ENV" not in runner_env
    assert "prepared under /work/target/llvm-cov-target" in capsys.readouterr().out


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
        _fake_run(calls, show_env_status=0, runner_status=0),
    )

    status = prepare.main(
        environment={"CARGO_BUILD_BUILD_DIR": "/elsewhere"},
        working_directory=tmp_path,
    )

    assert status == 2
    assert not calls
    assert "CARGO_BUILD_BUILD_DIR" in capsys.readouterr().err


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
        _fake_run(calls, show_env_status=7, runner_status=0),
    )

    status = prepare.main(environment={"CARGO": "cargo"}, working_directory=tmp_path)

    assert status == 2
    assert len(calls) == 1
    error = capsys.readouterr().err
    assert "show-env failed" in error
    assert "exited with status 7" in error


def test_main_propagates_runner_failure(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A failed preparation returns the runner's status unchanged."""
    calls: list[dict[str, typ.Any]] = []
    monkeypatch.setattr(
        prepare.subprocess,
        "run",
        _fake_run(calls, show_env_status=0, runner_status=124),
    )

    status = prepare.main(environment={"CARGO": "cargo"}, working_directory=tmp_path)

    assert status == 124
