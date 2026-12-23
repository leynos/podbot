"""Contracts for Podbot's coverage-environment nested preparation."""

from __future__ import annotations

import pathlib

import pytest
import coverage_environment as env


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

    assert parsed["LLVM_PROFILE_FILE"] == "/target/podbot-%p-%18m.profraw", (
        "quoted profile paths must be unquoted"
    )
    assert parsed["__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS"] == (
        "-C\x1finstrument-coverage\x1f--cfg=coverage"
    ), "encoded wrapper flags must survive unchanged"
    assert parsed["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov", (
        "plain assignments must be retained"
    )
    assert "info: cargo-llvm-cov currently setting cfg(coverage)" not in parsed, (
        "non-assignment informational lines must be ignored"
    )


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
    assert env.normalize_profile_name(profile_name) == expected, (
        "profile module signatures must be normalized for plain libtest"
    )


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

    assert target_directory == tmp_path / "target" / "llvm-cov-target", (
        "the effective target must use cargo-llvm-cov's suffix"
    )
    assert build["LLVM_PROFILE_FILE"] == str(
        tmp_path / "target/llvm-cov-target/podbot-%p-%m.profraw"
    ), "the profile path must point into the effective target"
    assert build["RUSTC_WRAPPER"] == "/bin/cargo-llvm-cov", (
        "the coverage wrapper must remain active"
    )
    assert build["CARGO_LLVM_COV"] == "1", "coverage markers must be retained"
    assert build["__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"] == "/bin/admission", (
        "the wrapped admission chain must be retained"
    )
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

    assert combined["CARGO_LLVM_COV"] == "1", "coverage values must be applied"
    assert combined["CARGO_PROFILE_DEV_CODEGEN_BACKEND"] == "llvm", (
        "the coverage backend must replace an inherited backend"
    )
    assert combined["CARGO_PROFILE_TEST_CODEGEN_BACKEND"] == "llvm", (
        "test coverage must use the LLVM backend"
    )
    assert "CARGO_LLVM_COV_TARGET_DIR" not in combined, (
        "show-env directory leaks must be dropped"
    )
    assert combined["SHOW_ENV_ONLY"] == "keep", (
        "unrelated inherited variables must be preserved"
    )


@pytest.mark.parametrize("location", ["cargo-config", "manifest"])
def test_backend_overrides_detect_cranelift(
    tmp_path: pathlib.Path, location: str
) -> None:
    """Cranelift in either Cargo configuration position forces LLVM."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[package]\nname = "podbot"\n', encoding="utf-8")
    if location == "cargo-config":
        config_dir = tmp_path / ".cargo"
        config_dir.mkdir()
        (config_dir / "config.toml").write_text(
            '[profile.dev]\ncodegen-backend = "cranelift"\n', encoding="utf-8"
        )
    else:
        manifest.write_text(
            '[package]\nname = "podbot"\n'
            '[profile.test]\ncodegen-backend = "cranelift"\n',
            encoding="utf-8",
        )

    assert env.coverage_backend_overrides(manifest) == {
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "llvm",
        "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "llvm",
    }, "both profile sections must be forced onto the LLVM backend"


def test_backend_overrides_are_empty_without_cranelift(tmp_path: pathlib.Path) -> None:
    """Ordinary projects keep the inherited backend selection."""
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text(
        '[package]\nname = "podbot"\n[profile.dev]\ndebug = 0\n', encoding="utf-8"
    )

    assert env.coverage_backend_overrides(manifest) == {}, (
        "projects without Cranelift must not gain backend overrides"
    )


def test_selection_arguments_match_coverage_action_defaults() -> None:
    """The prep selection is --tests with internal and default features."""
    assert env.selection_arguments(
        env.COVERAGE_FEATURES,
        with_default_features=env.COVERAGE_WITH_DEFAULT_FEATURES,
        use_cargo_nextest=env.COVERAGE_USE_CARGO_NEXTEST,
    ) == ["--tests", "--features", "internal"], (
        "the preparation selection must match the shared action"
    )
    assert env.COVERAGE_FEATURES == "internal", "coverage features must stay pinned"
    assert env.COVERAGE_WITH_DEFAULT_FEATURES is True, (
        "default features must remain enabled"
    )
    assert env.COVERAGE_USE_CARGO_NEXTEST is False, "coverage must use plain libtest"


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

    assert arguments[arguments.index("--manifest-path") + 1] == "Cargo.toml", (
        "the manifest path must be forwarded"
    )
    assert arguments[arguments.index("--workspace") + 1] == "--target-dir", (
        "the target directory must follow the workspace selection"
    )
    assert arguments[arguments.index("--target-dir") + 1] == str(target), (
        "the effective llvm-cov target directory must be forwarded"
    )
    assert arguments.count("--tests") == 1, "tests must be selected exactly once"
    assert arguments[arguments.index("--features") + 1] == "internal", (
        "coverage features must match the action"
    )
