"""Parity contracts for coverage environment normalization."""

from __future__ import annotations

import argparse
import pathlib

import coverage_environment as env
import coverage_selection as selection
import prepare_coverage_nested as prepare
import pytest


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
        selection._environment_flag({"FLAG": value}, "FLAG", default=not expected)
        is expected
    ), "both shared-action boolean spellings must parse to the same value"


def test_environment_flag_defaults_for_unset_and_blank_values() -> None:
    """Unset and blank inputs keep the declared default, matching ``_env_bool``."""
    assert selection._environment_flag({}, "FLAG", default=True) is True, (
        "an unset truthy input must use the declared default"
    )
    assert selection._environment_flag({}, "FLAG", default=False) is False, (
        "an unset falsy input must use the declared default"
    )
    assert selection._environment_flag({"FLAG": ""}, "FLAG", default=True) is True, (
        "a blank truthy input must use the declared default"
    )
    assert (
        selection._environment_flag({"FLAG": "   "}, "FLAG", default=False) is False
    ), "a whitespace-only falsy input must use the declared default"


def test_environment_flag_rejects_invalid_values_with_the_variable_name() -> None:
    """An invalid workflow input fails with the variable a caller must correct."""
    with pytest.raises(ValueError, match="COVERAGE_WITH_DEFAULT_FEATURES.*maybe"):
        selection._environment_flag(
            {"COVERAGE_WITH_DEFAULT_FEATURES": "maybe"},
            "COVERAGE_WITH_DEFAULT_FEATURES",
            default=True,
        )


def test_coverage_inputs_read_the_shared_workflow_variables() -> None:
    """Preparation and the coverage action resolve the same feature selection."""
    assert env.coverage_inputs({}) == env.CoverageSelection(
        features="internal", with_default_features=True, use_cargo_nextest=False
    ), "unset coverage inputs must use the shared action defaults"
    custom = env.coverage_inputs(
        {
            "COVERAGE_FEATURES": "experimental",
            "COVERAGE_WITH_DEFAULT_FEATURES": "false",
            "COVERAGE_USE_CARGO_NEXTEST": "off",
        }
    )
    assert custom.features == "experimental", (
        "coverage features must come from the workflow environment"
    )
    assert custom.with_default_features is False, (
        "the default-feature switch must follow the workflow environment"
    )
    assert custom.use_cargo_nextest is False, (
        "the nextest switch must follow the workflow environment"
    )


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

    assert combined["RUSTFLAGS"] == inherited["RUSTFLAGS"], (
        "the runner must preserve inherited compiler flags"
    )
    assert (
        combined["CARGO_ENCODED_RUSTFLAGS"] == inherited["CARGO_ENCODED_RUSTFLAGS"]
    ), "the runner must preserve encoded compiler flags"
    assert combined["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov", (
        "the runner must use the coverage wrapper"
    )
    assert combined["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/sccache", (
        "the wrapped admission chain must remain visible"
    )
    assert combined["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm", (
        "the coverage backend must override Cranelift"
    )
    assert combined["UNRELATED"] == "keep", (
        "the runner must preserve unrelated inherited variables"
    )
    for leaked in env.SHOW_ENV_LEAKS:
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

    assert "CARGO_PROFILE_DEV_CODEGEN_BACKEND" not in combined, (
        "an inherited dev backend must be cleared before coverage"
    )
    assert "CARGO_PROFILE_TEST_CODEGEN_BACKEND" not in combined, (
        "an inherited test backend must be cleared before coverage"
    )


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

    assert target_directory == tmp_path / "target" / "llvm-cov-target", (
        "a relative target directory must resolve from the invocation directory"
    )
    assert build["LLVM_PROFILE_FILE"] == str(
        target_directory / "podbot-%p-%m.profraw"
    ), "the profile path must use the resolved libtest target"
    assert build["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov", (
        "the coverage wrapper must be retained"
    )
    assert build["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/admission", (
        "the wrapped admission chain must be retained"
    )
    assert "CARGO_LLVM_COV_TARGET_DIR" not in build, (
        "show-env target leaks must be removed"
    )
    assert "CARGO_LLVM_COV_BUILD_DIR" not in build, (
        "show-env build leaks must be removed"
    )
    assert "CARGO_LLVM_COV_SHOW_ENV" not in build, "show-env mode leaks must be removed"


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

    assert build["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm", (
        "parent Cargo config must force the dev LLVM backend"
    )
    assert build["CARGO_PROFILE_TEST_CODEGEN_BACKEND"] == "llvm", (
        "parent Cargo config must force the test LLVM backend"
    )


@pytest.mark.parametrize("value", ["0", "-1", "nan", "inf", "-inf", "abc", ""])
def test_coverage_timeout_rejects_non_positive_non_finite_and_text(
    value: str,
) -> None:
    """The preparation deadline is always a finite positive number of seconds."""
    with pytest.raises(argparse.ArgumentTypeError):
        prepare._positive_timeout(value)
