"""Docs coherence: Pages links resolve; SVG well-formed; PNG magic present."""

from __future__ import annotations

import re
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "docs"
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"


def test_pages_relative_links_exist() -> None:
    index = DOCS / "index.html"
    html = index.read_text(encoding="utf-8")
    for attr in re.findall(r'(?:src|href)="([^"#]+)"', html):
        if attr.startswith(("http://", "https://", "mailto:", "javascript:")):
            continue
        target = (DOCS / attr).resolve()
        assert target.exists(), f"Broken link in docs/index.html: {attr} -> {target}"


def test_brand_kit_and_examples() -> None:
    required = [
        ROOT / "assets" / "logo.svg",
        ROOT / "assets" / "logo.png",
        DOCS / "assets" / "logo.svg",
        DOCS / "assets" / "logo.png",
        DOCS / "assets" / "icon.svg",
        DOCS / ".nojekyll",
        DOCS / "assets" / "examples" / "architecture-overview.svg",
        DOCS / "assets" / "examples" / "architecture-overview.png",
    ]
    for path in required:
        assert path.exists(), path
        if path.suffix == ".svg":
            root = ET.fromstring(path.read_text(encoding="utf-8"))
            assert root.tag.endswith("svg")
            assert "viewBox" in root.attrib
        if path.suffix == ".png":
            assert path.read_bytes()[:8] == PNG_MAGIC


def test_core_docs_exist() -> None:
    for name in (
        "purpose.md",
        "architecture.md",
        "running.md",
        "how-to.md",
        "TESTING.md",
        "EVIDENCE.md",
        "README.md",
        "usermanual/README.md",
        "usermanual/01-getting-started.md",
        "usermanual/07-troubleshooting-and-faq.md",
    ):
        assert (DOCS / name).exists(), name


def test_community_and_changelog_files_exist() -> None:
    for name in (
        "CHANGELOG.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
        "CODE_OF_CONDUCT.md",
    ):
        path = ROOT / name
        assert path.exists(), path
        assert path.read_text(encoding="utf-8").strip(), f"{name} is empty"
    assert not (ROOT / ".github" / "CONTRIBUTING.md").exists()
    assert not (ROOT / ".github" / "CODE_OF_CONDUCT.md").exists()


def test_markdown_links_resolve() -> None:
    root_pages = [
        ROOT / name
        for name in (
            "README.md",
            "AGENTS.md",
            "CHANGELOG.md",
            "CODE_OF_CONDUCT.md",
            "CONTRIBUTING.md",
            "HANDOFF.md",
            "SECURITY.md",
        )
    ]
    for page in [*root_pages, *DOCS.rglob("*.md")]:
        for link in re.findall(r"\]\(([^)\s]+)\)", page.read_text(encoding="utf-8")):
            path = link.split("#", 1)[0]
            if path and not path.startswith(("http:", "https:", "mailto:")):
                assert (page.parent / path).exists(), f"{page}: {link}"


def test_installer_respects_cargo_target_directory(tmp_path: Path) -> None:
    import os
    import subprocess

    target = tmp_path / "custom target"
    prefix = tmp_path / "installation"
    release = target / "release"
    release.mkdir(parents=True)
    binaries = [
        "aibterm",
        "aibtermd",
        "aibterm-tui",
        "aibterm-gui",
        "aibterm-mcp",
        "aibterm-shim",
    ]
    for name in binaries:
        source = release / name
        source.write_text(name)
        source.chmod(0o755)
    subprocess.run(
        [ROOT / "scripts/install.sh", "--prefix", prefix, "--skip-build"],
        env={**os.environ, "CARGO_TARGET_DIR": str(target)},
        cwd=tmp_path,
        check=True,
    )
    for name in binaries:
        executable = prefix / "bin" / name
        assert executable.resolve() == prefix / "share/aibterm/bin" / name
        assert executable.read_text() == name
        assert os.access(executable, os.X_OK)
