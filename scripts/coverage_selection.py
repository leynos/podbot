"""Coverage feature selection shared with the generate-coverage action.

The shared coverage action reads workflow variables to choose features and the
test harness. This module resolves those inputs with the same spellings so the
runner's preparation environment matches the timed coverage run.

Examples
--------
>>> coverage_inputs({"COVERAGE_FEATURES": "internal"}).arguments()
['--tests', '--features', 'internal']
"""

from __future__ import annotations

import pathlib
from collections.abc import Mapping
from dataclasses import dataclass

#: Coverage feature selection shared with the workflows' generate-coverage input.
COVERAGE_FEATURES = "internal"

#: Whether the coverage run enables the workspace's default features.
COVERAGE_WITH_DEFAULT_FEATURES = True

#: Whether the coverage action uses nextest; the shared workflows use plain libtest.
COVERAGE_USE_CARGO_NEXTEST = False

#: Environment keys whose values drive the coverage feature selection.
COVERAGE_FEATURES_VARIABLE = "COVERAGE_FEATURES"
COVERAGE_WITH_DEFAULT_FEATURES_VARIABLE = "COVERAGE_WITH_DEFAULT_FEATURES"
COVERAGE_USE_CARGO_NEXTEST_VARIABLE = "COVERAGE_USE_CARGO_NEXTEST"


def selection_arguments(
    features: str,
    *,
    with_default_features: bool,
    use_cargo_nextest: bool,
) -> list[str]:
    """Return the Cargo selection matching the shared action's plain-libtest run.

    Parameters
    ----------
    features:
        Whitespace-separated Cargo feature list.
    with_default_features:
        Whether Cargo's default features remain enabled.
    use_cargo_nextest:
        Whether the shared action selects nextest instead of libtest.

    Returns
    -------
    list[str]
        Cargo arguments selecting the matching tests and features.

    Raises
    ------
    ValueError
        If nextest is requested; preparation supports plain libtest only.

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
    """Coverage feature and harness inputs shared with the coverage action.

    Attributes
    ----------
    features:
        Whitespace-separated Cargo feature list.
    with_default_features:
        Whether Cargo's default features remain enabled.
    use_cargo_nextest:
        Whether the shared action selects nextest instead of libtest.
    """

    features: str = COVERAGE_FEATURES
    with_default_features: bool = COVERAGE_WITH_DEFAULT_FEATURES
    use_cargo_nextest: bool = COVERAGE_USE_CARGO_NEXTEST

    def arguments(self) -> list[str]:
        """Return the plain-libtest Cargo selection for these inputs.

        Returns
        -------
        list[str]
            Cargo arguments selecting the matching tests and features.

        Raises
        ------
        ValueError
            If nextest is requested; preparation supports plain libtest only.
        """
        return selection_arguments(
            self.features,
            with_default_features=self.with_default_features,
            use_cargo_nextest=self.use_cargo_nextest,
        )


def coverage_inputs(inherited: Mapping[str, str]) -> CoverageSelection:
    """Return the coverage features, default-feature switch and nextest switch.

    The environment values are the same ones the workflows pass to the shared
    coverage action, so preparation and measurement share one feature source.

    Parameters
    ----------
    inherited:
        Environment containing the workflow's coverage feature variables.

    Returns
    -------
    CoverageSelection
        The resolved feature and harness inputs.

    Raises
    ------
    ValueError
        If a workflow boolean variable is not a recognized spelling.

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

    Parameters
    ----------
    manifest_path:
        Manifest forwarded to the shared coverage action.
    target_directory:
        Effective ``llvm-cov-target`` directory chosen by show-env.
    selection:
        Coverage feature and harness inputs; defaults to the shared values.

    Returns
    -------
    list[str]
        Runner arguments selecting the coverage workspace and target directory.

    Raises
    ------
    ValueError
        If the selection requests nextest; preparation supports plain libtest
        only.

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
