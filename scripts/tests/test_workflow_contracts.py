"""What the workflow files must say, and why each rule exists.

Three rules, each written from a specific failure rather than from a
general wish for tidiness.

The **pin** rule requires a full commit SHA, because a tag or a branch is
mutable. Which commit is named is Dependabot's to move. A reference must
descend from shared-actions `c6125f1`, where `setup-rust` began exporting
`RUSTC_WRAPPER`; an earlier commit installs sccache and caches nothing.

The **watchdog** rule exists because the budget was inherited. An
inherited default is a value this repository never states and cannot
notice changing.

The **placement** rule exists because a folded scalar whose continuation
is indented more deeply than its first line keeps the line break, and the
resulting `runs-on` carries a newline inside the expression. GitHub
evaluates it anyway, so a green run is not evidence the defect is absent
and nothing but a contract will find it.

The last of those cannot be proved by this repository's own files: no
job here folds its `runs-on` across lines, so a check parametrized over them passes
whether or not it discriminates anything. The mechanism is driven
directly with constructed documents, in both directions, and the real
files are asserted separately.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest
from workflow_contracts import (
    WorkflowReadError,
    load_workflow_documents,
    shared_actions_references,
)
from workflow_contracts import parse as parse_workflow

#: A 40-hex commit, which is the only form a reference may take. A tag or
#: a branch is mutable, and a short SHA is ambiguous.
COMMIT_SHA = re.compile(r"\A[0-9a-f]{40}\Z")


def test_every_shared_actions_reference_is_a_commit(
    workflow_texts: dict[str, str],
) -> None:
    """A mutable ref is not a pin, and a short one is not unique."""
    references = shared_actions_references(workflow_texts)

    assert references, (
        "no shared-actions reference was found at all; the reader matches by "
        "repository prefix, so an empty result means the reader is broken "
        "rather than that the workflows stopped using the repository"
    )
    for reference in references:
        assert COMMIT_SHA.match(reference.ref), (
            f"{reference.workflow} pins {reference.path} at {reference.ref!r}, "
            f"which is not a 40-hex commit"
        )


def test_a_file_that_is_not_utf8_is_refused_by_name(tmp_path: Path) -> None:
    """The refusal names the file, because the directory holds several."""
    (tmp_path / "ci.yml").write_bytes(b"jobs:\n  lint:\n    runs-on: \xff\n")

    with pytest.raises(WorkflowReadError, match=re.escape("ci.yml could not be read")):
        load_workflow_documents(tmp_path)


def test_yaml_that_does_not_parse_is_refused() -> None:
    """A parse failure is this reader's own error, not PyYAML's.

    The distinction matters to a caller: `WorkflowReadError` is the one
    exception these contracts expect, and a `yaml.YAMLError` escaping from
    something that reads like a query is an unhandled crash.
    """
    with pytest.raises(
        WorkflowReadError, match=re.escape("ci.yml could not be parsed")
    ):
        parse_workflow("ci.yml", "jobs: [unclosed\n")


@pytest.mark.parametrize(
    "text",
    ["- lint\n- test\n", "just a string\n", "\n"],
    ids=["list", "scalar", "empty"],
)
def test_a_document_that_is_not_a_mapping_is_refused(text: str) -> None:
    """Each of these parses cleanly and is still not a workflow.

    The empty case is the one worth naming: an empty file yields `None`,
    which would otherwise reach every `of_type` walk below as a document.
    """
    with pytest.raises(WorkflowReadError, match=re.escape("ci.yml is not a mapping")):
        parse_workflow("ci.yml", text)


def test_a_duplicated_key_is_refused_rather_than_resolved() -> None:
    """PyYAML keeps the last of two equal keys and says nothing.

    A job declaring `runs-on` twice would parse into a document holding
    only the second label, so the placement rule would read a half GitHub
    may not run. Refusing is the one reading that cannot be wrong.
    """
    text = "jobs:\n  a:\n    runs-on: ubuntu-latest\n    runs-on: windows-latest\n"

    with pytest.raises(WorkflowReadError, match="duplicate key 'runs-on'"):
        parse_workflow("ci.yml", text)


def test_the_same_key_in_two_jobs_is_not_a_duplicate() -> None:
    """Narrow as well as sufficient: the refusal is per mapping."""
    text = "jobs:\n  a:\n    runs-on: x\n  b:\n    runs-on: y\n"

    assert sorted(parse_workflow("ci.yml", text)["jobs"]) == ["a", "b"]


def test_a_workflow_with_an_upper_case_suffix_is_read(tmp_path: Path) -> None:
    """GitHub runs `CI.YML`, so a case-sensitive glob would skip a lane."""
    (tmp_path / "CI.YML").write_text("jobs: {}\n", encoding="utf-8")
    (tmp_path / "notes.txt").write_text("jobs: {}\n", encoding="utf-8")

    assert sorted(load_workflow_documents(tmp_path)) == ["CI.YML"]
