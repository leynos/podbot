"""Real Cargo and trybuild reuse and invalidation checks for nested builds."""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shlex
import shutil
import subprocess
import tempfile
import tomllib
from collections.abc import Mapping

REPOSITORY_ROOT = pathlib.Path(__file__).resolve().parents[2]
FIXTURE_CRATES = ("helper", "trybuild_reuse_fixture")
BUILD_TIMEOUT_SECONDS = 1200
RUN_TIMEOUT_SECONDS = 900


def _cargo_command() -> list[str]:
    """Return the configured Cargo command as an argument vector."""
    configured = os.environ.get("CARGO", "cargo")
    return shlex.split(configured) or ["cargo"]


def _locked_trybuild_version(lockfile: pathlib.Path) -> str:
    """Read the exactly locked trybuild version from the repository lockfile."""
    lock = tomllib.loads(lockfile.read_text(encoding="utf-8"))
    versions = [
        package["version"]
        for package in lock["package"]
        if package.get("name") == "trybuild"
    ]
    if len(versions) != 1:
        raise AssertionError(f"expected one trybuild lock entry, found {versions!r}")
    return versions[0]


def _write_fixture(fixture: pathlib.Path, trybuild_version: str) -> pathlib.Path:
    """Create an offline trybuild fixture with a local path dependency."""
    helper = fixture / "helper"
    (helper / "src").mkdir(parents=True)
    (fixture / "src").mkdir()
    (fixture / "tests").mkdir()
    (fixture / "Cargo.toml").write_text(
        "\n".join(
            [
                "[package]",
                'name = "trybuild_reuse_fixture"',
                'version = "0.1.0"',
                'edition = "2021"',
                "",
                "[features]",
                "extra = []",
                "",
                "[dependencies]",
                'helper = { path = "helper" }',
                "",
                "[dev-dependencies]",
                f'trybuild = {{ version = "={trybuild_version}", features = ["diff"] }}',
                "",
            ]
        ),
        encoding="utf-8",
    )
    (fixture / "src" / "lib.rs").write_text(
        "pub fn value() -> u32 {\n"
        "    helper::value()\n"
        "}\n\n"
        '#[cfg(feature = "extra")]\n'
        "pub fn extra_value() -> u32 {\n"
        "    3\n"
        "}\n",
        encoding="utf-8",
    )
    (fixture / "tests" / "pass.rs").write_text(
        "fn main() {\n    let _ = trybuild_reuse_fixture::value();\n}\n",
        encoding="utf-8",
    )
    (fixture / "tests" / "ui.rs").write_text(
        "#[test]\n"
        "fn passes() {\n"
        "    let cases = trybuild::TestCases::new();\n"
        '    cases.pass("tests/pass.rs");\n'
        "}\n",
        encoding="utf-8",
    )
    _write_helper(helper, "0.1.0", "1")
    shutil.copyfile(REPOSITORY_ROOT / "Cargo.lock", fixture / "Cargo.lock")
    return fixture


def _write_helper(helper: pathlib.Path, version: str, value: str) -> None:
    """Write one local helper dependency version and implementation."""
    (helper / "Cargo.toml").write_text(
        "\n".join(
            [
                "[package]",
                'name = "helper"',
                f'version = "{version}"',
                'edition = "2021"',
                "",
            ]
        ),
        encoding="utf-8",
    )
    (helper / "src" / "lib.rs").write_text(
        f"pub fn value() -> u32 {{\n    {value}\n}}\n", encoding="utf-8"
    )


def _environment(target: pathlib.Path, fixture: pathlib.Path) -> dict[str, str]:
    """Return the subprocess environment for fixture Cargo and trybuild runs."""
    environment = os.environ.copy()
    environment["CARGO_TARGET_DIR"] = str(target)
    environment["CARGO_TERM_COLOR"] = "never"
    environment["CARGO_MANIFEST_DIR"] = str(fixture)
    return environment


def _is_ui_executable_message(message: Mapping[str, object]) -> bool:
    """Return whether a Cargo JSON message names the built ui executable."""
    target = message.get("target")
    has_ui_target = isinstance(target, Mapping) and target.get("name") == "ui"
    return (
        message.get("reason") == "compiler-artifact"
        and has_ui_target
        and bool(message.get("executable"))
    )


def _emitted_executable(output: str) -> pathlib.Path:
    """Return the ui harness path from Cargo's JSON message stream."""
    for line in output.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(message, Mapping) and _is_ui_executable_message(message):
            return pathlib.Path(str(message["executable"]))
    raise AssertionError("cargo emitted no executable for the ui harness")


def _build_harness(
    fixture: pathlib.Path,
    target: pathlib.Path,
    *extra_arguments: str,
) -> pathlib.Path:
    """Build the trybuild harness executable and return its emitted path."""
    environment = _environment(target, fixture)
    completed = subprocess.run(
        [
            *_cargo_command(),
            "test",
            "--offline",
            "--manifest-path",
            str(fixture / "Cargo.toml"),
            "--test",
            "ui",
            "--no-run",
            "--message-format=json",
            *extra_arguments,
        ],
        cwd=fixture,
        env=environment,
        check=False,
        capture_output=True,
        text=True,
        timeout=BUILD_TIMEOUT_SECONDS,
    )
    assert completed.returncode == 0, completed.stderr
    return _emitted_executable(completed.stdout)


def _run_harness(
    executable: pathlib.Path,
    fixture: pathlib.Path,
    target: pathlib.Path,
    *,
    env_overrides: Mapping[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    """Execute the harness directly against the fixture's per-test build tree."""
    environment = _environment(target, fixture)
    environment["CARGO_PKG_NAME"] = "trybuild_reuse_fixture"
    environment.update(env_overrides or {})
    completed = subprocess.run(
        [str(executable)],
        cwd=fixture,
        env=environment,
        check=False,
        capture_output=True,
        text=True,
        timeout=RUN_TIMEOUT_SECONDS,
    )
    assert completed.returncode == 0, completed.stdout + completed.stderr
    return completed


def _artifact_snapshots(target: pathlib.Path) -> dict[str, dict[str, str]]:
    """Snapshot nested dependency and fixture artifacts by path and content."""
    nested = target / "tests" / "trybuild"
    snapshots: dict[str, dict[str, str]] = {}
    for crate in FIXTURE_CRATES:
        crate_name = crate.replace("-", "_")
        artifacts: dict[str, str] = {}
        for path in sorted(nested.rglob(f"lib{crate_name}-*.rlib")):
            content = path.read_bytes()
            digest = hashlib.sha256(content).hexdigest()[:16]
            descriptor = f"{path.stat().st_mtime_ns}:{len(content)}:{digest}"
            artifacts[str(path.relative_to(nested))] = descriptor
        snapshots[crate] = artifacts
    return snapshots


def _assert_rlib_changed(
    before: Mapping[str, dict[str, str]],
    after: Mapping[str, dict[str, str]],
    crate: str,
    message: str,
) -> None:
    """Assert that one fixture crate's nested rlib was rebuilt."""
    assert after[crate] != before[crate], message


def _assert_stable_warm_run(
    executable: pathlib.Path,
    fixture: pathlib.Path,
    target: pathlib.Path,
) -> dict[str, dict[str, str]]:
    """Run a prepared harness twice and require identical nested artifacts."""
    _run_harness(executable, fixture, target)
    generated_manifest = target / "tests" / "trybuild" / "trybuild_reuse_fixture"
    assert (generated_manifest / "Cargo.toml").is_file(), (
        "the first trybuild run must generate its nested manifest"
    )
    initial = _artifact_snapshots(target)
    assert all(initial[crate] for crate in FIXTURE_CRATES), (
        "the fixture and helper must produce nested rlibs"
    )
    _run_harness(executable, fixture, target)
    assert _artifact_snapshots(target) == initial, (
        "an unchanged warm run must reuse every nested artifact"
    )
    return initial


def _assert_source_invalidation(
    executable: pathlib.Path,
    fixture: pathlib.Path,
    target: pathlib.Path,
    initial: Mapping[str, dict[str, str]],
) -> dict[str, dict[str, str]]:
    """Change the helper source and require dependent nested rebuilds."""
    _write_helper(fixture / "helper", "0.1.0", "2")
    _run_harness(executable, fixture, target)
    source_changed = _artifact_snapshots(target)
    _assert_rlib_changed(
        initial, source_changed, "helper", "helper source must rebuild helper"
    )
    _assert_rlib_changed(
        initial,
        source_changed,
        "trybuild_reuse_fixture",
        "helper source must rebuild the dependent fixture",
    )
    return source_changed


def _assert_version_invalidation(
    executable: pathlib.Path,
    fixture: pathlib.Path,
    target: pathlib.Path,
    source_changed: Mapping[str, dict[str, str]],
) -> dict[str, dict[str, str]]:
    """Change the helper version and lockfile and require a helper rebuild."""
    _write_helper(fixture / "helper", "0.1.2", "2")
    lockfile = fixture / "Cargo.lock"
    lockfile.write_text(
        lockfile.read_text(encoding="utf-8").replace(
            'name = "helper"\nversion = "0.1.0"',
            'name = "helper"\nversion = "0.1.2"',
        ),
        encoding="utf-8",
    )
    _run_harness(executable, fixture, target)
    version_changed = _artifact_snapshots(target)
    _assert_rlib_changed(
        source_changed,
        version_changed,
        "helper",
        "a helper version and lockfile change must rebuild the helper",
    )
    return version_changed


def _assert_feature_invalidation(
    fixture: pathlib.Path,
    target: pathlib.Path,
    version_changed: Mapping[str, dict[str, str]],
) -> tuple[pathlib.Path, dict[str, dict[str, str]]]:
    """Rebuild with an extra feature and require a dependent fixture rebuild."""
    feature_executable = _build_harness(fixture, target, "--features", "extra")
    _run_harness(feature_executable, fixture, target)
    feature_changed = _artifact_snapshots(target)
    _assert_rlib_changed(
        version_changed,
        feature_changed,
        "trybuild_reuse_fixture",
        "enabling an extra feature must rebuild the fixture",
    )
    return feature_executable, feature_changed


def _assert_flag_invalidation(
    executable: pathlib.Path,
    fixture: pathlib.Path,
    target: pathlib.Path,
    feature_changed: Mapping[str, dict[str, str]],
) -> None:
    """Add an encoded rustflag and require both nested crates to rebuild."""
    inherited = [
        part
        for part in os.environ.get("CARGO_ENCODED_RUSTFLAGS", "").split("\x1f")
        if part
    ]
    changed_flags = "\x1f".join([*inherited, "--cfg", "reuse_probe"])
    _run_harness(
        executable,
        fixture,
        target,
        env_overrides={"CARGO_ENCODED_RUSTFLAGS": changed_flags},
    )
    flag_changed = _artifact_snapshots(target)
    _assert_rlib_changed(
        feature_changed,
        flag_changed,
        "helper",
        "changing encoded rustflags must rebuild the helper",
    )
    _assert_rlib_changed(
        feature_changed,
        flag_changed,
        "trybuild_reuse_fixture",
        "changing encoded rustflags must rebuild the fixture",
    )


def test_real_trybuild_reuses_artifacts_and_invalidates_changed_inputs() -> None:
    """A real nested Cargo tree is reusable until an input changes."""
    scratch_parent = REPOSITORY_ROOT / "target"
    scratch_parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(
        dir=scratch_parent, prefix="nested-reuse-"
    ) as scratch:
        workspace = pathlib.Path(scratch)
        trybuild_version = _locked_trybuild_version(REPOSITORY_ROOT / "Cargo.lock")
        fixture = _write_fixture(workspace / "fixture", trybuild_version)
        target = workspace / "target"

        executable = _build_harness(fixture, target)
        initial = _assert_stable_warm_run(executable, fixture, target)
        source_changed = _assert_source_invalidation(
            executable, fixture, target, initial
        )
        version_changed = _assert_version_invalidation(
            executable, fixture, target, source_changed
        )
        feature_executable, feature_changed = _assert_feature_invalidation(
            fixture, target, version_changed
        )
        _assert_flag_invalidation(feature_executable, fixture, target, feature_changed)
