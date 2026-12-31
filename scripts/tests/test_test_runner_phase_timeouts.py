"""Contracts for phase-specific runner deadlines."""

from __future__ import annotations

import pytest
import test_runner


@pytest.mark.parametrize(
    ("arguments", "environment", "expected"),
    [
        (["--prepare-nested"], {}, 3600.0),
        (["--prepare-nested"], {"PODBOT_TEST_PREP_TIMEOUT": "11"}, 11.0),
        ([], {}, 1800.0),
        ([], {"PODBOT_TEST_TIMEOUT": "13"}, 13.0),
        (
            ["--prepare-nested", "--timeout", "42"],
            {"PODBOT_TEST_PREP_TIMEOUT": "11"},
            42.0,
        ),
    ],
    ids=["prep-default", "prep-fallback", "verify-default", "verify-fallback", "cli"],
)
def test_phase_specific_timeout_defaults(
    arguments: list[str],
    environment: dict[str, str],
    expected: float,
) -> None:
    """Preparation and verification resolve independent deadlines by phase."""
    parsed = test_runner._parse_arguments(arguments, environment)

    assert parsed.timeout == expected, (
        "each phase must resolve its own default or fallback deadline"
    )


def test_invalid_preparation_timeout_environment_is_a_parser_error(
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An invalid phase timeout names its environment variable and exits 2."""
    with pytest.raises(SystemExit) as exit_info:
        test_runner._parse_arguments(
            ["--prepare-nested"], {"PODBOT_TEST_PREP_TIMEOUT": "zero"}
        )

    error = capsys.readouterr().err
    assert exit_info.value.code == 2, "invalid timeout configuration must exit 2"
    assert "PODBOT_TEST_PREP_TIMEOUT" in error, (
        "the parser error must name the invalid timeout variable"
    )
