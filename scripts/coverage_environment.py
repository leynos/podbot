"""Normalize cargo-llvm-cov show-env output like the shared coverage action.

The pinned ``generate-coverage`` action's build-only mode derives a build
environment from ``cargo llvm-cov show-env``: it uses the effective
``llvm-cov-target`` directory, replaces nextest's module signature with plain
libtest's ``%m``, drops show-env-only variables, and applies Cranelift backend
overrides and unsets. These pure helpers mirror that normalization so Podbot's
preparation runs in the same environment as the coverage action's real fixture
run.
"""

from __future__ import annotations

import pathlib
import re
import shlex
from collections.abc import Iterator, Mapping
from dataclasses import dataclass

#: Variables ``cargo llvm-cov show-env`` prints that must not leak into the
#: build environment, matching the pinned shared coverage action.
SHOW_ENV_LEAKS = frozenset(
    {
        "CARGO_LLVM_COV_SHOW_ENV",
        "CARGO_LLVM_COV_TARGET_DIR",
        "CARGO_LLVM_COV_BUILD_DIR",
    }
)

#: Directory, under cargo-llvm-cov's target directory, where its own runs build.
LLVM_COV_TARGET_SUBDIR = "llvm-cov-target"

#: Cargo profile backend variables the shared action unsets before applying its
#: LLVM backend overrides.
COVERAGE_ENV_UNSETS = (
    "CARGO_PROFILE_DEV_CODEGEN_BACKEND",
    "CARGO_PROFILE_TEST_CODEGEN_BACKEND",
)

#: Inherited directory overrides the shared action's build-only mode rejects.
REJECTED_INHERITED_DIRECTORIES = (
    "CARGO_LLVM_COV_TARGET_DIR",
    "CARGO_LLVM_COV_BUILD_DIR",
    "CARGO_BUILD_BUILD_DIR",
)

#: Coverage feature selection shared with the workflows' generate-coverage input.
COVERAGE_FEATURES = "internal"

#: Whether the coverage run enables the workspace's default features.
COVERAGE_WITH_DEFAULT_FEATURES = True

#: Whether the coverage action uses nextest; the shared workflows use plain libtest.
COVERAGE_USE_CARGO_NEXTEST = False

#: The pinned cargo-llvm-cov version the workflows install before preparation.
CARGO_LLVM_COV_VERSION = "0.9.0"

#: Environment keys whose values drive the coverage feature selection.
COVERAGE_FEATURES_VARIABLE = "COVERAGE_FEATURES"
COVERAGE_WITH_DEFAULT_FEATURES_VARIABLE = "COVERAGE_WITH_DEFAULT_FEATURES"
COVERAGE_USE_CARGO_NEXTEST_VARIABLE = "COVERAGE_USE_CARGO_NEXTEST"

#: Matches the thread-count module signature ``show-env`` gives nextest-style
#: profile names, such as ``%18m``, so a plain libtest run uses ``%m``.
_NEXTEST_MODULE_SIGNATURE = re.compile(r"%\d+m")

#: Matches a Cargo configuration line selecting the Cranelift backend.
_CRANELIFT_BACKEND = re.compile(
    r'^[ \t]*codegen-backend\s*=\s*["\']cranelift["\']',
    flags=re.MULTILINE,
)

#: Matches a Cargo profile section header in a manifest.
_PROFILE_SECTION = re.compile(r"^\s*\[(?P<section>[^\]]+)\]\s*(?:#.*)?$")

#: Matches the Cranelift backend setting within a manifest profile section.
_MANIFEST_CRANELIFT = re.compile(r"""^codegen-backend\s*=\s*["']cranelift["']""")


def parse_show_env(output: str) -> dict[str, str]:
    """Return the ``KEY=value`` pairs printed by ``cargo llvm-cov show-env``.

    The parsing matches the pinned shared action: each value is read with
    shell quoting, and values that are not ``KEY=value`` pairs are ignored.

    Examples
    --------
    >>> parse_show_env("RUSTC_WRAPPER=cargo-llvm-cov\\n")
    {'RUSTC_WRAPPER': 'cargo-llvm-cov'}
    >>> parse_show_env("not an assignment\\n")
    {}
    """
    pairs: dict[str, str] = {}
    for line in output.splitlines():
        key, separator, value = line.partition("=")
        if not separator or not key.isidentifier():
            continue
        try:
            pairs[key] = " ".join(shlex.split(value))
        except ValueError as exc:
            message = (
                f"cannot parse the value of {key} printed by cargo llvm-cov show-env"
            )
            raise ValueError(message) from exc
    return pairs


def _cargo_config_uses_cranelift(candidate: pathlib.Path) -> bool:
    """Return whether one Cargo configuration file selects Cranelift."""
    try:
        content = candidate.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return False
    return bool(_CRANELIFT_BACKEND.search(content))


def _uses_cranelift_backend(manifest_path: pathlib.Path) -> bool:
    """Search upward from the manifest directory for Cranelift config."""
    search_dir = manifest_path.resolve().parent
    while True:
        for name in ("config.toml", "config"):
            candidate = search_dir / ".cargo" / name
            if candidate.is_file() and _cargo_config_uses_cranelift(candidate):
                return True
        parent = search_dir.parent
        if parent == search_dir:
            return False
        search_dir = parent


def _is_profile_section(section: str) -> bool:
    """Return whether a manifest section header configures a Cargo profile."""
    return section == "profile" or section.startswith("profile.")


def _section_name(line: str) -> str | None:
    """Return the header name when the line opens a manifest section."""
    match = _PROFILE_SECTION.match(line)
    return None if match is None else match["section"]


def _is_ignored_manifest_line(line: str) -> bool:
    """Return whether a manifest line is blank, a comment, or a `//` marker."""
    stripped = line.strip()
    return not stripped or stripped.startswith(("#", "//"))


def _profile_lines(content: str) -> Iterator[str]:
    """Yield manifest lines that belong to a Cargo profile section."""
    in_profile_section = False
    for line in content.splitlines():
        section = _section_name(line)
        if section is not None:
            in_profile_section = _is_profile_section(section)
        elif in_profile_section and not _is_ignored_manifest_line(line):
            yield line


def _manifest_uses_cranelift_backend(manifest_path: pathlib.Path) -> bool:
    """Return whether any manifest profile section selects Cranelift."""
    try:
        content = manifest_path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return False
    return any(
        _MANIFEST_CRANELIFT.match(line.strip()) is not None
        for line in _profile_lines(content)
    )


def coverage_backend_overrides(manifest_path: pathlib.Path) -> dict[str, str]:
    """Return the LLVM backend overrides for a Cranelift-configured project.

    Examples
    --------
    A project without Cranelift keeps the inherited backend selection.
    """
    if not _uses_cranelift_backend(manifest_path) and not (
        _manifest_uses_cranelift_backend(manifest_path)
    ):
        return {}
    return {
        "CARGO_PROFILE_DEV_CODEGEN_BACKEND": "llvm",
        "CARGO_PROFILE_TEST_CODEGEN_BACKEND": "llvm",
    }


def normalize_profile_name(profile_name: str) -> str:
    """Rewrite a nextest-style module signature to plain libtest ``%m``.

    Examples
    --------
    >>> normalize_profile_name("podbot-%p-%18m.profraw")
    'podbot-%p-%m.profraw'
    """
    return _NEXTEST_MODULE_SIGNATURE.sub("%m", profile_name)


def _reject_separate_build_directory(printed: Mapping[str, str]) -> None:
    """Reject show-env output whose build directory differs from its target."""
    build_dir = printed.get("CARGO_LLVM_COV_BUILD_DIR")
    target_root = printed.get("CARGO_LLVM_COV_TARGET_DIR")
    if build_dir is None or build_dir == target_root:
        return
    message = (
        "coverage preparation does not support a separate Cargo build "
        "(build.build-dir); cargo-llvm-cov reports "
        f"{build_dir!r} apart from its target directory"
    )
    raise ValueError(message)


def _coverage_target_directory(
    target_root: str | None,
    working_directory: pathlib.Path | None,
) -> pathlib.Path:
    """Resolve the effective llvm-cov target directory from show-env."""
    target_base = pathlib.Path(target_root or "target")
    if not target_base.is_absolute() and working_directory is not None:
        target_base = working_directory / target_base
    return target_base / LLVM_COV_TARGET_SUBDIR


def build_coverage_environment(
    printed: Mapping[str, str],
    manifest_path: pathlib.Path,
    *,
    working_directory: pathlib.Path | None = None,
) -> tuple[dict[str, str], pathlib.Path]:
    """Build the action's normalized build-only environment and target directory.

    Raises
    ------
    ValueError
        If ``show-env`` reports a separate Cargo build directory, as a configured
        ``build.build-dir`` would; the shared action rejects that combination.
    """
    _reject_separate_build_directory(printed)
    environment = {
        key: value for key, value in printed.items() if key not in SHOW_ENV_LEAKS
    }
    target_directory = _coverage_target_directory(
        printed.get("CARGO_LLVM_COV_TARGET_DIR"), working_directory
    )
    profile_name = pathlib.Path(environment.get("LLVM_PROFILE_FILE", "")).name
    if profile_name:
        environment["LLVM_PROFILE_FILE"] = str(
            target_directory / normalize_profile_name(profile_name)
        )
    environment.update(coverage_backend_overrides(manifest_path))
    return environment, target_directory


def runner_environment(
    inherited: Mapping[str, str],
    coverage_environment: Mapping[str, str],
) -> dict[str, str]:
    """Return the runner environment with coverage unsets and overrides applied.

    Examples
    --------
    >>> runner_environment({"A": "1", "CARGO_LLVM_COV_TARGET_DIR": "x"}, {"B": "2"})
    {'A': '1', 'B': '2'}
    """
    environment = {
        key: value
        for key, value in inherited.items()
        if key not in SHOW_ENV_LEAKS and key not in COVERAGE_ENV_UNSETS
    }
    environment.update(coverage_environment)
    return environment


def selection_arguments(
    features: str,
    *,
    with_default_features: bool,
    use_cargo_nextest: bool,
) -> list[str]:
    """Return the Cargo selection matching the shared action's plain-libtest run.

    Examples
    --------
    >>> selection_arguments("internal", with_default_features=True, use_cargo_nextest=False)
    ['--tests', '--features', 'internal']
    """
    if use_cargo_nextest:
        message = (
            "coverage preparation supports plain libtest only; "
            "set use-cargo-nextest to false"
        )
        raise ValueError(message)
    arguments = ["--tests"]
    if not with_default_features:
        arguments.append("--no-default-features")
    if features:
        arguments.extend(["--features", features])
    return arguments


def _environment_flag(
    inherited: Mapping[str, str], variable: str, *, default: bool
) -> bool:
    """Read one boolean coverage input like the shared coverage action.

    Unset and blank values use *default*, matching the action's ``_env_bool``
    helper. Recognized truthy values are ``true``, ``1``, ``yes``, and ``on``;
    recognized falsy values are ``false``, ``0``, ``no``, and ``off``.
    """
    raw = inherited.get(variable)
    if raw is None or not raw.strip():
        return default
    lowered = raw.strip().lower()
    if lowered in {"true", "1", "yes", "on"}:
        return True
    if lowered in {"false", "0", "no", "off"}:
        return False
    message = f"{variable} must be true or false, got {raw!r}"
    raise ValueError(message)


@dataclass(frozen=True)
class CoverageSelection:
    """Coverage feature and harness inputs shared with the coverage action."""

    features: str = COVERAGE_FEATURES
    with_default_features: bool = COVERAGE_WITH_DEFAULT_FEATURES
    use_cargo_nextest: bool = COVERAGE_USE_CARGO_NEXTEST

    def arguments(self) -> list[str]:
        """Return the plain-libtest Cargo selection for these inputs."""
        return selection_arguments(
            self.features,
            with_default_features=self.with_default_features,
            use_cargo_nextest=self.use_cargo_nextest,
        )


def coverage_inputs(inherited: Mapping[str, str]) -> CoverageSelection:
    """Return the coverage features, default-feature switch and nextest switch.

    The environment values are the same ones the workflows pass to the shared
    coverage action, so preparation and measurement share one feature source.

    Examples
    --------
    >>> coverage_inputs({})
    CoverageSelection(features='internal', with_default_features=True, use_cargo_nextest=False)
    """
    features = inherited.get(COVERAGE_FEATURES_VARIABLE, COVERAGE_FEATURES)
    with_default = _environment_flag(
        inherited,
        COVERAGE_WITH_DEFAULT_FEATURES_VARIABLE,
        default=COVERAGE_WITH_DEFAULT_FEATURES,
    )
    use_nextest = _environment_flag(
        inherited,
        COVERAGE_USE_CARGO_NEXTEST_VARIABLE,
        default=COVERAGE_USE_CARGO_NEXTEST,
    )
    return CoverageSelection(
        features=features,
        with_default_features=with_default,
        use_cargo_nextest=use_nextest,
    )


def runner_arguments(
    manifest_path: pathlib.Path,
    target_directory: pathlib.Path,
    selection: CoverageSelection | None = None,
) -> list[str]:
    """Return the runner arguments for the coverage preparation mode.

    The shared coverage action passes ``--manifest-path`` and ``--workspace``
    to ``cargo llvm-cov``, which writes those options after its own
    ``--target-dir``. The runner therefore receives ``--target-dir`` after the
    workspace selection so its parsed target directory matches the action's
    effective ``llvm-cov-target`` directory.

    Examples
    --------
    >>> arguments = runner_arguments(pathlib.Path("Cargo.toml"), pathlib.Path("t"))
    >>> arguments[arguments.index("--features") + 1]
    'internal'
    """
    selected = CoverageSelection() if selection is None else selection
    return [
        "--manifest-path",
        str(manifest_path),
        "--workspace",
        "--target-dir",
        str(target_directory),
        *selected.arguments(),
    ]
