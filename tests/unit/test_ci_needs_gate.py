"""Tests for scripts/ci-needs-gate.sh: which changes may skip the verification gate."""

from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "ci-needs-gate.sh"

_GIT_ENV = {
    "GIT_AUTHOR_NAME": "test",
    "GIT_AUTHOR_EMAIL": "test@example.invalid",
    "GIT_COMMITTER_NAME": "test",
    "GIT_COMMITTER_EMAIL": "test@example.invalid",
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_SYSTEM": os.devnull,
}


def _git(repo: Path, *args: str) -> str:
    res = subprocess.run(
        ["git", *args],
        cwd=repo,
        env={**os.environ, **_GIT_ENV},
        text=True,
        capture_output=True,
        check=True,
    )
    return res.stdout


def _write(repo: Path, name: str, text: str) -> None:
    path = repo / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _commit(repo: Path, message: str) -> None:
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", message)


def _needs_gate(repo: Path, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(SCRIPT), *args],
        cwd=repo,
        env={**os.environ, **_GIT_ENV, **env},
        text=True,
        capture_output=True,
        check=False,
    )


@pytest.fixture
def repo(tmp_path: Path) -> Path:
    """A repository of its own, with one commit that holds code and documentation."""
    _git(tmp_path, "init", "-q", "-b", "main")
    _write(tmp_path, "src/lib.rs", "pub fn one() {}\n")
    _write(tmp_path, "README.md", "# readme\n")
    _write(tmp_path, "docs/guide.md", "# guide\n")
    _write(tmp_path, "docs/index.html", "<p>index</p>\n")
    _write(tmp_path, "docs/assets/logo.svg", "<svg/>\n")
    _commit(tmp_path, "base")
    return tmp_path


def _edit(name: str):
    return lambda repo: _write(repo, name, "changed\n")


def _edit_all(*names: str):
    def change(repo: Path) -> None:
        for name in names:
            _write(repo, name, "changed\n")

    return change


def _move_source_into_docs(repo: Path) -> None:
    _git(repo, "mv", "src/lib.rs", "docs/lib.md")


def _delete_source(repo: Path) -> None:
    (repo / "src/lib.rs").unlink()


@pytest.mark.parametrize(
    ("change", "expected"),
    [
        pytest.param(_edit("README.md"), "false", id="markdown at the root"),
        pytest.param(_edit("docs/guide.md"), "false", id="markdown under docs"),
        pytest.param(_edit("docs/index.html"), "false", id="other file under docs"),
        pytest.param(_edit("docs/manual/new page.md"), "false", id="new docs file with a space"),
        pytest.param(_edit("crates/core/NOTES.md"), "false", id="markdown beside code"),
        pytest.param(_edit("docs/a\nb.md"), "false", id="docs file with a line break"),
        pytest.param(_edit("README.md\nscript"), "true", id="line break that hides a script"),
        pytest.param(_edit("docs/assets/logo.svg"), "true", id="docs asset"),
        pytest.param(_edit("docs/interfaces.md"), "true", id="document compiled into a test"),
        pytest.param(_edit("docs/assets/README.md"), "true", id="markdown among docs assets"),
        pytest.param(_edit("src/lib.rs"), "true", id="source file"),
        pytest.param(_edit("scripts/ci-needs-gate.sh"), "true", id="script"),
        pytest.param(_edit(".github/workflows/ci.yml"), "true", id="workflow"),
        pytest.param(_edit("notes with space.txt"), "true", id="other file with a space"),
        # Use a distinct stem so case-insensitive volumes don't edit README.md.
        pytest.param(_edit("UPPER.MD"), "true", id="unusual spelling is not trusted"),
        pytest.param(_edit_all("README.md", "src/lib.rs"), "true", id="docs and source together"),
        pytest.param(_edit_all("README.md", "docs/guide.md"), "false", id="two docs files"),
        pytest.param(_move_source_into_docs, "true", id="source moved into docs"),
        pytest.param(_delete_source, "true", id="source deleted"),
    ],
)
def test_only_documentation_changes_skip_the_gate(repo: Path, change, expected: str) -> None:
    change(repo)
    _commit(repo, "change")

    res = _needs_gate(repo, "HEAD^1", "HEAD")

    assert res.returncode == 0, res.stderr
    assert res.stdout == expected + "\n"


def test_a_pull_request_merge_is_judged_by_its_own_changes(repo: Path) -> None:
    """CI checks out the pull request merged into its base; the base may have moved on."""
    _git(repo, "checkout", "-q", "-b", "topic")
    _write(repo, "README.md", "# readme, improved\n")
    _commit(repo, "docs only")
    _git(repo, "checkout", "-q", "main")
    _write(repo, "src/lib.rs", "pub fn two() {}\n")
    _commit(repo, "code on the base branch")
    _git(repo, "merge", "-q", "--no-ff", "-m", "merge topic", "topic")

    docs_only = _needs_gate(repo, "HEAD^1", "HEAD")
    assert docs_only.returncode == 0, docs_only.stderr
    assert docs_only.stdout == "false\n"

    # Seen from the topic branch, the same merge brings in code.
    with_code = _needs_gate(repo, "HEAD^2", "HEAD")
    assert with_code.stdout == "true\n"


def test_no_difference_needs_the_gate(repo: Path) -> None:
    res = _needs_gate(repo, "HEAD", "HEAD")

    assert res.returncode == 0, res.stderr
    assert res.stdout == "true\n"


@pytest.mark.parametrize(
    "args",
    [
        pytest.param(("no-such-commit", "HEAD"), id="unknown base"),
        pytest.param(("HEAD", "no-such-commit"), id="unknown head"),
        pytest.param(("--stat", "HEAD"), id="an option in place of a commit"),
        pytest.param(("HEAD",), id="one argument"),
        pytest.param((), id="no argument"),
    ],
)
def test_an_error_never_reads_as_skip(repo: Path, args: tuple[str, ...]) -> None:
    res = _needs_gate(repo, *args)

    assert res.returncode != 0
    assert res.stdout == ""


def test_outside_a_repository_is_an_error(tmp_path: Path) -> None:
    # The ceiling keeps git from finding a repository above the temporary directory.
    res = _needs_gate(tmp_path, "HEAD^1", "HEAD", GIT_CEILING_DIRECTORIES=str(tmp_path.parent))

    assert res.returncode != 0
    assert res.stdout == ""


def _documents_compiled_into_code() -> list[str]:
    """Paths that Rust sources pull in with include_str! or include_bytes!, if the script
    would otherwise take them for documentation."""
    found = set()
    pattern = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]+)"')
    for source in (ROOT / "crates").rglob("*.rs"):
        if "target" in source.relative_to(ROOT).parts:
            continue
        for target in pattern.findall(source.read_text(encoding="utf-8")):
            path = (source.parent / target).resolve()
            if path.is_relative_to(ROOT):
                name = path.relative_to(ROOT).as_posix()
                if name.endswith(".md") or name.startswith("docs/"):
                    found.add(name)
    return sorted(found)


def test_the_scan_for_compiled_documents_finds_the_known_one() -> None:
    assert "docs/interfaces.md" in _documents_compiled_into_code()


@pytest.mark.parametrize("name", _documents_compiled_into_code())
def test_a_document_compiled_into_code_needs_the_gate(repo: Path, name: str) -> None:
    _write(repo, name, "changed\n")
    _commit(repo, "change")

    res = _needs_gate(repo, "HEAD^1", "HEAD")

    assert res.returncode == 0, res.stderr
    assert res.stdout == "true\n", f"add {name} to the code list in scripts/ci-needs-gate.sh"
