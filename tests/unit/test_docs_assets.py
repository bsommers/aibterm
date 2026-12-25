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
