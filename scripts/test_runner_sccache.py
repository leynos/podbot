"""Start a configured sccache server outside supervised child ownership."""

from __future__ import annotations

import pathlib
import subprocess

#: Environment keys tried for a configured sccache wrapper. cargo-llvm-cov moves
#: an existing RUSTC_WRAPPER into its pre-existing wrapper variable.
_WRAPPER_VARIABLES = (
    "RUSTC_WRAPPER",
    "__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING",
)


def _sccache_wrapper(value: str) -> tuple[str, ...] | None:
    """Return the wrapper path when its program name is sccache.

    Cargo and cargo-llvm-cov pass the wrapper as a single program path, not as
    a shell command, so spaces, apostrophes and Windows separators are kept
    intact.
    """
    if not value:
        return None
    # PureWindowsPath also accepts POSIX separators, so a Windows-style path is
    # recognized even when this helper is exercised on a POSIX host.
    if pathlib.PureWindowsPath(value).name.lower() not in {
        "sccache",
        "sccache.exe",
    }:
        return None
    return (value,)


def configured_sccache_start_command(
    environment: dict[str, str],
) -> tuple[str, ...] | None:
    """Return a best-effort start command for a configured sccache wrapper."""
    for variable in _WRAPPER_VARIABLES:
        wrapper = _sccache_wrapper(environment.get(variable, ""))
        if wrapper is not None:
            return (*wrapper, "--start-server")
    return None


def start_configured_sccache(environment: dict[str, str]) -> None:
    """Start sccache before process supervision, without making it required."""
    command = configured_sccache_start_command(environment)
    if command is None:
        return
    # Keep the prestarted server alive so a later compiler cannot auto-start
    # an owned daemon inside the supervisor's process tree.
    environment["SCCACHE_IDLE_TIMEOUT"] = "0"
    try:
        subprocess.run(
            command,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return
