"""Make-level contracts for required nested preparation before verification."""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import textwrap
import typing as typ

import pytest
from make_dry_run import dry_run_recipe

REPOSITORY_ROOT = pathlib.Path(__file__).resolve().parents[2]


def _dry_run_with_timeout_environment(
    overrides: tuple[str, ...],
    environment: dict[str, str],
    *,
    target: str,
) -> str:
    """Expand a preparation recipe with clean timeout variables."""
    make_environment = os.environ.copy()
    make_environment.pop("TEST_PREP_TIMEOUT", None)
    make_environment.pop("PODBOT_TEST_PREP_TIMEOUT", None)
    make_environment.update(environment)
    return dry_run_recipe(make_environment, overrides, target=target)


def _fake_uv(tmp_path: pathlib.Path) -> pathlib.Path:
    """Write a recording executable that stands in for uv."""
    script = tmp_path / "fake-uv.py"
    script.write_text(
        textwrap.dedent(
            """\
            #!/usr/bin/env python3
            import json
            import os
            import pathlib
            import sys

            record = pathlib.Path(os.environ["FAKE_UV_RECORD"])
            preparation = "--prepare-nested" in sys.argv[1:]
            with record.open("a", encoding="utf-8") as handle:
                handle.write(
                    json.dumps(
                        {
                            "argv": sys.argv[1:],
                            "preparation": preparation,
                            "rustflags": os.environ.get("RUSTFLAGS"),
                            "cargo": os.environ.get("CARGO"),
                            "target_dir": os.environ.get("CARGO_TARGET_DIR"),
                            "rustc_wrapper": os.environ.get("RUSTC_WRAPPER"),
                            "workspace_wrapper": os.environ.get(
                                "RUSTC_WORKSPACE_WRAPPER"
                            ),
                            "toolchain": os.environ.get("RUSTUP_TOOLCHAIN"),
                            "unrelated": os.environ.get("UNRELATED_TEST_ENV"),
                        }
                    )
                    + "\\n"
                )
            if preparation:
                raise SystemExit(int(os.environ.get("FAKE_UV_PREP_EXIT", "0")))
            raise SystemExit(int(os.environ.get("FAKE_UV_VERIFY_EXIT", "0")))
            """
        ),
        encoding="utf-8",
    )
    script.chmod(0o755)
    return script


def _run_make(
    tmp_path: pathlib.Path,
    target: str = "test",
    overrides: tuple[str, ...] = (),
    environment: dict[str, str] | None = None,
) -> tuple[subprocess.CompletedProcess[str], list[dict[str, typ.Any]]]:
    """Run one Make target with the recording uv and return its invocations."""
    record = tmp_path / "uv-record.jsonl"
    if record.exists():
        record.unlink()
    make_environment = os.environ.copy()
    for name in (
        "MAKEFLAGS",
        "MFLAGS",
        "MAKEOVERRIDES",
        "TEST_FLAGS",
        "TEST_TIMEOUT",
        "TEST_PREP_TIMEOUT",
        "PODBOT_TEST_TIMEOUT",
        "PODBOT_TEST_PREP_TIMEOUT",
        "BUILD_JOBS",
        "RUST_FLAGS",
        "CARGO",
        "UV",
    ):
        make_environment.pop(name, None)
    make_environment.update(
        {
            "UV": str(_fake_uv(tmp_path)),
            "CARGO": "/fake/cargo",
            "FAKE_UV_RECORD": str(record),
            "UNRELATED_TEST_ENV": "preserve-me",
        }
    )
    make_environment.update(environment or {})
    result = subprocess.run(
        ["make", "--no-print-directory", target, *overrides],
        cwd=REPOSITORY_ROOT,
        env=make_environment,
        capture_output=True,
        text=True,
        check=False,
    )
    invocations = (
        [json.loads(line) for line in record.read_text().splitlines()]
        if record.exists()
        else []
    )
    return result, invocations


def test_preparation_completes_before_verification_starts(
    tmp_path: pathlib.Path,
) -> None:
    """The gate runs one preparation invocation before one verification call."""
    result, invocations = _run_make(
        tmp_path,
        overrides=(
            "TEST_FLAGS=--features internal --test compile_contract",
            "TEST_PREP_TIMEOUT=91",
            "TEST_TIMEOUT=37",
            "RUST_FLAGS=-D warnings -W unused",
            "BUILD_JOBS=-j 2",
        ),
        environment={
            "CARGO_TARGET_DIR": "/fake/target",
            "RUSTC_WRAPPER": "/fake/admission",
            "RUSTC_WORKSPACE_WRAPPER": "/fake/workspace",
            "RUSTUP_TOOLCHAIN": "nightly-test",
        },
    )

    assert result.returncode == 0, result.stderr or "make test must succeed"
    assert [call["preparation"] for call in invocations] == [True, False], (
        "make test must prepare first and verify second"
    )
    preparation, verification = invocations
    assert "--timeout" in preparation["argv"], (
        "preparation must pass an explicit deadline to the runner"
    )
    assert preparation["argv"][preparation["argv"].index("--timeout") + 1] == "91", (
        "preparation must use TEST_PREP_TIMEOUT"
    )
    assert verification["argv"][verification["argv"].index("--timeout") + 1] == "37", (
        "verification must use TEST_TIMEOUT independently"
    )
    assert (
        preparation["argv"][preparation["argv"].index("--") + 1 :]
        == (verification["argv"][verification["argv"].index("--") + 1 :])
    ), "both phases must receive the same Cargo and libtest selection"
    assert preparation["rustflags"] == verification["rustflags"], (
        "both phases must receive the same compiler flags"
    )
    assert "-D warnings -W unused" in preparation["rustflags"], (
        "preparation must receive the caller's compiler flags"
    )
    assert preparation["cargo"] == verification["cargo"] == "/fake/cargo", (
        "both phases must resolve the same Cargo command"
    )
    assert preparation["target_dir"] == verification["target_dir"] == "/fake/target", (
        "both phases must use the same build directory"
    )
    assert (
        preparation["rustc_wrapper"]
        == verification["rustc_wrapper"]
        == "/fake/admission"
    ), "both phases must use the same compiler admission wrapper"
    assert (
        preparation["workspace_wrapper"]
        == verification["workspace_wrapper"]
        == "/fake/workspace"
    ), "both phases must use the same workspace wrapper"
    assert preparation["toolchain"] == verification["toolchain"] == "nightly-test", (
        "both phases must use the same toolchain"
    )
    assert preparation["unrelated"] == "preserve-me", (
        "the inherited environment must reach both phases"
    )


@pytest.mark.parametrize(
    ("exit_variable", "exit_status", "expect_verification"),
    [
        ("FAKE_UV_PREP_EXIT", "19", False),
        ("FAKE_UV_PREP_EXIT", "124", False),
        ("FAKE_UV_VERIFY_EXIT", "23", True),
    ],
    ids=["prep-failure", "prep-timeout", "verification-failure"],
)
def test_failed_preparation_stops_the_gate_and_never_verifies(
    tmp_path: pathlib.Path,
    exit_variable: str,
    exit_status: str,
    expect_verification: bool,
) -> None:
    """A nonzero or timed-out preparation fails make without starting verification."""
    result, invocations = _run_make(
        tmp_path,
        overrides=("TEST_FLAGS=--test compile_contract",),
        environment={exit_variable: exit_status},
    )

    assert result.returncode != 0, "the gate must fail when a phase fails"
    assert invocations, "the gate must have started the preparation phase"
    assert invocations[0]["preparation"] is True, (
        "the first invocation must be preparation"
    )
    if expect_verification:
        assert [call["preparation"] for call in invocations] == [True, False], (
            "a verification failure occurs only after successful preparation"
        )
    else:
        assert all(call["preparation"] for call in invocations), (
            "verification must not start after preparation fails"
        )
        assert len(invocations) == 1, (
            "a failed preparation must leave no verification invocation"
        )


def test_prepare_nested_tests_target_runs_only_preparation(
    tmp_path: pathlib.Path,
) -> None:
    """The explicit preparation target never runs the verification recipe."""
    result, invocations = _run_make(
        tmp_path,
        target="prepare-nested-tests",
        overrides=("TEST_FLAGS=--test compile_contract",),
    )

    assert result.returncode == 0, result.stderr or "prepare-nested-tests must succeed"
    assert [call["preparation"] for call in invocations] == [True], (
        "prepare-nested-tests must run only the preparation invocation"
    )


@pytest.mark.parametrize(
    "selection",
    [
        "",
        "--no-default-features --test cli_feature_gating --test compile_contract",
        "--features internal",
        "--test compile_contract -- ui_children_use_isolated_scratch --exact --test-threads=2",
        '--features "internal experimental" --test "*_contract"',
        "--test example_check",
        "--doc",
    ],
    ids=[
        "default",
        "no-default",
        "internal",
        "focused-overlap",
        "quoted-features-and-glob",
        "unrelated-target",
        "doc-only",
    ],
)
def test_both_phases_receive_the_same_selection_for_every_supported_shape(
    tmp_path: pathlib.Path,
    selection: str,
) -> None:
    """Preparation re-parses the selection instead of maintaining a second one."""
    overrides = (f"TEST_FLAGS={selection}",) if selection else ()

    result, invocations = _run_make(tmp_path, overrides=overrides)

    assert result.returncode == 0, (
        result.stderr or "both phases must succeed for every supported selection shape"
    )
    assert [call["preparation"] for call in invocations] == [True, False], (
        "both phases must run in preparation-then-verification order"
    )
    preparation, verification = invocations
    assert (
        preparation["argv"][preparation["argv"].index("--") + 1 :]
        == (verification["argv"][verification["argv"].index("--") + 1 :])
    ), "both phases must receive the identical TEST_FLAGS selection"


def test_warm_cache_keeps_outer_builds_and_prepares_both_ui_selections() -> None:
    """The cache writer prepares no-default and internal UI harnesses."""
    make_environment = os.environ.copy()
    for name in ("TEST_FLAGS", "TEST_PREP_TIMEOUT", "PODBOT_TEST_PREP_TIMEOUT"):
        make_environment.pop(name, None)

    command = dry_run_recipe(make_environment, target="warm-cache")

    assert "cargo test --no-run --no-default-features --test cli_feature_gating" in (
        command
    ), "warm-cache must keep the outer no-default-features build"
    assert "cargo test --no-run --features internal" in command, (
        "warm-cache must keep the outer internal-feature build"
    )
    assert (
        '--prepare-nested --timeout "3600" -- '
        "--no-default-features --test cli_feature_gating --test compile_contract"
    ) in command, "warm-cache must prepare the no-default UI selection"
    assert '--prepare-nested --timeout "3600" -- --features internal' in command, (
        "warm-cache must prepare the internal-feature UI selection"
    )


def test_coverage_preparation_receives_the_configured_cargo() -> None:
    """Coverage preparation resolves the same Cargo command as the Make lanes."""
    make_environment = os.environ.copy()
    make_environment["CARGO"] = "/custom/cargo"

    command = dry_run_recipe(make_environment, target="prepare-coverage-nested")

    assert 'CARGO="/custom/cargo"' in command, (
        "coverage preparation must receive the configured Cargo command"
    )


@pytest.mark.parametrize(
    ("selection", "expected_timeout"),
    [
        (((), {}), "3600"),
        (((), {"PODBOT_TEST_PREP_TIMEOUT": "11"}), "11"),
        ((("TEST_PREP_TIMEOUT=42",), {"PODBOT_TEST_PREP_TIMEOUT": "11"}), "42"),
    ],
    ids=["default", "environment-fallback", "explicit-override"],
)
@pytest.mark.parametrize(
    ("target", "expected_flag"),
    [
        ("prepare-nested-tests", "--prepare-nested --timeout"),
        ("prepare-coverage-nested", "--timeout"),
    ],
    ids=["test-target", "coverage-target"],
)
def test_preparation_timeout_precedence(
    target: str,
    expected_flag: str,
    selection: tuple[tuple[str, ...], dict[str, str]],
    expected_timeout: str,
) -> None:
    """TEST_PREP_TIMEOUT wins, then PODBOT_TEST_PREP_TIMEOUT, then 3600."""
    overrides, environment = selection
    command = _dry_run_with_timeout_environment(overrides, environment, target=target)

    assert f'{expected_flag} "{expected_timeout}"' in command, (
        "preparation timeout must follow TEST_PREP_TIMEOUT, environment fallback, "
        "then the 3600-second default"
    )
