#!/usr/bin/env python3
"""Deterministic SVG/PNG brand kit + architecture graphics for aibterm."""

from __future__ import annotations

import math
import shutil
import subprocess
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "assets"
DOCS_ASSETS = ROOT / "docs" / "assets"
ICONS = DOCS_ASSETS / "icons"
EXAMPLES = DOCS_ASSETS / "examples"

FONT_MONO = "ui-monospace, 'Cascadia Code', 'Fira Code', Menlo, Consolas, monospace"
FONT_SANS = "system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif"

DEFS = """
  <defs>
    <linearGradient id="bg-grad" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#04070f"/>
      <stop offset="50%" stop-color="#081022"/>
      <stop offset="100%" stop-color="#040814"/>
    </linearGradient>
    <radialGradient id="core-glow" cx="50%" cy="45%" r="55%">
      <stop offset="0%" stop-color="#00e5ff" stop-opacity="0.16"/>
      <stop offset="60%" stop-color="#0284c7" stop-opacity="0.05"/>
      <stop offset="100%" stop-color="#050811" stop-opacity="0"/>
    </radialGradient>
    <pattern id="major-grid" width="96" height="96" patternUnits="userSpaceOnUse">
      <path d="M 24 0 L 24 96 M 48 0 L 48 96 M 72 0 L 72 96 M 0 24 L 96 24 M 0 48 L 96 48 M 0 72 L 96 72"
            fill="none" stroke="#38bdf8" stroke-width="0.5" stroke-opacity="0.08"/>
      <path d="M 96 0 L 0 0 0 96" fill="none" stroke="#00e5ff" stroke-width="0.9" stroke-opacity="0.18"/>
      <circle cx="0" cy="0" r="1.5" fill="#00e5ff" fill-opacity="0.35"/>
    </pattern>
    <filter id="neon-glow" x="-30%" y="-30%" width="160%" height="160%">
      <feGaussianBlur stdDeviation="3.5" result="blur"/>
      <feMerge>
        <feMergeNode in="blur"/>
        <feMergeNode in="SourceGraphic"/>
      </feMerge>
    </filter>
  </defs>
"""


def hex_points(cx: float, cy: float, r: float, rotate_deg: float = -90.0) -> str:
    pts = []
    for i in range(6):
        ang = math.radians(rotate_deg + i * 60.0)
        pts.append(f"{cx + r * math.cos(ang):.1f},{cy + r * math.sin(ang):.1f}")
    return " ".join(pts)


def hud_reticles(x: int, y: int, w: int, h: int, size: int = 12, color: str = "#00e5ff") -> str:
    return "\n".join(
        [
            f'<path d="M {x} {y + size} L {x} {y} L {x + size} {y}" fill="none" stroke="{color}" stroke-width="2"/>',
            f'<path d="M {x + w - size} {y} L {x + w} {y} L {x + w} {y + size}" fill="none" stroke="{color}" stroke-width="2"/>',
            f'<path d="M {x} {y + h - size} L {x} {y + h} L {x + size} {y + h}" fill="none" stroke="{color}" stroke-width="2"/>',
            f'<path d="M {x + w - size} {y + h} L {x + w} {y + h} L {x + w} {y + h - size}" fill="none" stroke="{color}" stroke-width="2"/>',
        ]
    )


def write_svg(path: Path, body: str, width: int, height: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    svg = f'''<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" role="img">
{DEFS}
{body}
</svg>
'''
    path.write_text(svg, encoding="utf-8")
    ET.fromstring(path.read_text(encoding="utf-8"))


def svg_to_png(svg_path: Path, png_path: Path, width: int) -> None:
    png_path.parent.mkdir(parents=True, exist_ok=True)
    if shutil.which("rsvg-convert"):
        subprocess.run(
            ["rsvg-convert", "-w", str(width), "-o", str(png_path), str(svg_path)],
            check=True,
        )
    elif shutil.which("magick"):
        subprocess.run(
            [
                "magick",
                "-background",
                "none",
                "-density",
                "192",
                str(svg_path),
                "-resize",
                f"{width}x",
                str(png_path),
            ],
            check=True,
        )
    else:
        raise SystemExit("need rsvg-convert or magick to rasterize PNGs")
    magic = png_path.read_bytes()[:8]
    assert magic == b"\x89PNG\r\n\x1a\n", f"bad PNG magic: {png_path}"


def emblem(cx: float, cy: float, scale: float = 1.0) -> str:
    outer = hex_points(cx, cy, 190 * scale)
    inner = hex_points(cx, cy, 135 * scale, rotate_deg=-60.0)
    spokes = []
    for i in range(6):
        ang = math.radians(-90 + i * 60)
        x2 = cx + 135 * scale * math.cos(ang)
        y2 = cy + 135 * scale * math.sin(ang)
        spokes.append(
            f'<line x1="{cx:.1f}" y1="{cy:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" '
            f'stroke="#38bdf8" stroke-width="{2.5 * scale:.1f}" stroke-opacity="0.75"/>'
        )
    nodes = []
    for i in range(6):
        ang = math.radians(-90 + i * 60)
        x = cx + 190 * scale * math.cos(ang)
        y = cy + 190 * scale * math.sin(ang)
        nodes.append(
            f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{5 * scale:.1f}" fill="#00e5ff" filter="url(#neon-glow)"/>'
        )
    # isometric diamond core
    d = 42 * scale
    diamond = f"{cx},{cy - d} {cx + d},{cy} {cx},{cy + d} {cx - d},{cy}"
    return f'''
  <polygon points="{outer}" fill="none" stroke="#00e5ff" stroke-width="{4 * scale:.1f}" filter="url(#neon-glow)"/>
  <polygon points="{inner}" fill="none" stroke="#38bdf8" stroke-width="{2.2 * scale:.1f}" stroke-dasharray="{8 * scale:.0f} {6 * scale:.0f}"/>
  {"".join(spokes)}
  {"".join(nodes)}
  <polygon points="{diamond}" fill="#00ff9d" fill-opacity="0.22" stroke="#00ff9d" stroke-width="{3 * scale:.1f}" filter="url(#neon-glow)"/>
  <rect x="{cx - 18 * scale:.1f}" y="{cy - 18 * scale:.1f}" width="{36 * scale:.1f}" height="{36 * scale:.1f}"
        fill="none" stroke="#00e5ff" stroke-width="{2 * scale:.1f}" transform="rotate(45 {cx} {cy})"/>
'''


def render_square_icon() -> None:
    body = f'''
  <rect width="512" height="512" fill="url(#bg-grad)"/>
  <rect width="512" height="512" fill="url(#major-grid)"/>
  <rect width="512" height="512" fill="url(#core-glow)"/>
  {emblem(256, 256, 1.0)}
'''
    out = ASSETS / "logo.svg"
    write_svg(out, body, 512, 512)
    svg_to_png(out, ASSETS / "logo.png", 512)
    # favicon copy
    write_svg(DOCS_ASSETS / "icon.svg", body, 512, 512)
    svg_to_png(DOCS_ASSETS / "icon.svg", DOCS_ASSETS / "icon.png", 256)


def render_hero_banner() -> None:
    body = f'''
  <rect width="1200" height="360" fill="url(#bg-grad)"/>
  <rect width="1200" height="360" fill="url(#major-grid)"/>
  <rect width="1200" height="360" fill="url(#core-glow)"/>
  <rect x="28" y="28" width="1144" height="304" rx="18" fill="#0b1428" fill-opacity="0.90" stroke="#00e5ff" stroke-width="1.5"/>
  {hud_reticles(28, 28, 1144, 304, 16)}
  <g transform="translate(40,20) scale(0.72)">{emblem(256, 256, 1.0)}</g>
  <text x="420" y="130" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="64" font-weight="700" letter-spacing="4">aibterm</text>
  <text x="424" y="175" fill="#00e5ff" font-family="{FONT_SANS}" font-size="22">AI-aware terminal control plane</text>
  <text x="424" y="215" fill="#94a3b8" font-family="{FONT_MONO}" font-size="16">daemon · CLI · TUI · GUI · MCP · SSH</text>
  <g font-family="{FONT_MONO}" font-size="14">
    <rect x="424" y="245" width="150" height="36" rx="8" fill="#050811" stroke="#00ff9d" stroke-width="1.5"/>
    <text x="442" y="268" fill="#00ff9d">v0.1.0 PHASE1</text>
    <rect x="590" y="245" width="130" height="36" rx="8" fill="#050811" stroke="#38bdf8" stroke-width="1.5"/>
    <text x="608" y="268" fill="#38bdf8">10 crates</text>
    <rect x="736" y="245" width="170" height="36" rx="8" fill="#050811" stroke="#00e5ff" stroke-width="1.5"/>
    <text x="754" y="268" fill="#00e5ff">ghostty-vt 0.9</text>
    <rect x="922" y="245" width="200" height="36" rx="8" fill="#050811" stroke="#ffb800" stroke-width="1.5"/>
    <text x="940" y="268" fill="#ffb800">verify --quick ✓</text>
  </g>
'''
    out = DOCS_ASSETS / "logo.svg"
    write_svg(out, body, 1200, 360)
    svg_to_png(out, DOCS_ASSETS / "logo.png", 1200)


def category_icon(name: str, glyph: str) -> None:
    body = f'''
  <rect width="64" height="64" fill="#050811"/>
  <rect x="4" y="4" width="56" height="56" rx="12" fill="#070d1c" stroke="#00e5ff" stroke-width="1.75"/>
  <path d="M 12 20 H 52 M 12 32 H 52 M 12 44 H 52" stroke="#38bdf8" stroke-opacity="0.15" stroke-width="1"/>
  {glyph}
'''
    write_svg(ICONS / f"icon-{name}.svg", body, 64, 64)


def render_category_icons() -> None:
    category_icon(
        "daemon",
        '<circle cx="32" cy="32" r="10" fill="none" stroke="#00e5ff" stroke-width="2.5"/>'
        '<circle cx="32" cy="32" r="3" fill="#00ff9d"/>'
        '<path d="M32 12 V18 M32 46 V52 M12 32 H18 M46 32 H52" stroke="#38bdf8" stroke-width="2.5" stroke-linecap="round"/>',
    )
    category_icon(
        "session",
        '<rect x="16" y="18" width="32" height="28" rx="3" fill="none" stroke="#00e5ff" stroke-width="2.5"/>'
        '<path d="M20 26 H44 M20 32 H38 M20 38 H42" stroke="#38bdf8" stroke-width="2" stroke-linecap="round"/>',
    )
    category_icon(
        "layout",
        '<rect x="14" y="16" width="16" height="32" rx="2" fill="none" stroke="#00e5ff" stroke-width="2.5"/>'
        '<rect x="34" y="16" width="16" height="14" rx="2" fill="none" stroke="#38bdf8" stroke-width="2.5"/>'
        '<rect x="34" y="34" width="16" height="14" rx="2" fill="none" stroke="#00ff9d" stroke-width="2.5"/>',
    )
    category_icon(
        "checkpoint",
        '<path d="M32 14 L46 22 V38 L32 50 L18 38 V22 Z" fill="none" stroke="#00e5ff" stroke-width="2.5"/>'
        '<path d="M24 32 L30 38 L42 24" fill="none" stroke="#00ff9d" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>',
    )
    category_icon(
        "mailbox",
        '<rect x="14" y="22" width="36" height="24" rx="3" fill="none" stroke="#00e5ff" stroke-width="2.5"/>'
        '<path d="M14 22 L32 36 L50 22" fill="none" stroke="#38bdf8" stroke-width="2.5" stroke-linejoin="round"/>',
    )
    category_icon(
        "harness",
        '<path d="M20 44 L32 16 L44 44" fill="none" stroke="#00e5ff" stroke-width="2.5" stroke-linejoin="round"/>'
        '<circle cx="32" cy="40" r="4" fill="#00ff9d"/>'
        '<path d="M24 30 H40" stroke="#38bdf8" stroke-width="2.5"/>',
    )
    category_icon(
        "remote",
        '<path d="M18 32 H46" stroke="#00e5ff" stroke-width="2.5"/>'
        '<circle cx="18" cy="32" r="5" fill="none" stroke="#38bdf8" stroke-width="2.5"/>'
        '<circle cx="46" cy="32" r="5" fill="none" stroke="#00ff9d" stroke-width="2.5"/>'
        '<path d="M28 24 L36 32 L28 40" fill="none" stroke="#00e5ff" stroke-width="2.5" stroke-linejoin="round"/>',
    )
    category_icon(
        "mcp",
        '<rect x="14" y="20" width="36" height="24" rx="4" fill="none" stroke="#00e5ff" stroke-width="2.5"/>'
        '<text x="20" y="37" fill="#00ff9d" font-family="' + FONT_MONO + '" font-size="11" font-weight="700">MCP</text>',
    )


def panel(x: int, y: int, w: int, h: int, title: str, lines: list[str], accent: str = "#00e5ff") -> str:
    body = [
        f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="10" fill="#0b1428" fill-opacity="0.92" stroke="{accent}" stroke-width="1.5"/>',
        hud_reticles(x, y, w, h, 10, accent),
        f'<text x="{x + 16}" y="{y + 28}" fill="{accent}" font-family="{FONT_MONO}" font-size="16" font-weight="700">{title}</text>',
    ]
    for i, line in enumerate(lines):
        body.append(
            f'<text x="{x + 16}" y="{y + 54 + i * 22}" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="13">{line}</text>'
        )
    return "\n".join(body)


def arrow(x1: int, y1: int, x2: int, y2: int, color: str = "#38bdf8") -> str:
    return (
        f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{color}" stroke-width="2" marker-end="url(#arrow)"/>'
    )


def render_architecture() -> None:
    body = f'''
  <defs>
    <marker id="arrow" markerWidth="10" markerHeight="10" refX="8" refY="3" orient="auto">
      <path d="M0,0 L8,3 L0,6 Z" fill="#38bdf8"/>
    </marker>
  </defs>
  <rect width="1200" height="720" fill="url(#bg-grad)"/>
  <rect width="1200" height="720" fill="url(#major-grid)"/>
  <text x="40" y="48" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="28" font-weight="700">aibterm architecture</text>
  <text x="40" y="76" fill="#94a3b8" font-family="{FONT_SANS}" font-size="16">Uniform Command/Result surface · daemon-owned PTY + ghostty-vt</text>
  {panel(40, 110, 220, 160, "CLI", ["aibterm", "session/layout", "checkpoint/mail", "harness/remote"], "#00e5ff")}
  {panel(280, 110, 220, 160, "TUI", ["ratatui panes", "Tile/Stack/Grid", "help overlay", "mouse DnD"], "#38bdf8")}
  {panel(520, 110, 220, 160, "GUI", ["egui + wgpu", "context menus", "drag chips", "file drop"], "#00e5ff")}
  {panel(760, 110, 220, 160, "MCP", ["stdio JSON-RPC", "tools 1:1 cmds", "AGENTS.md", "agent drivers"], "#00ff9d")}
  {panel(1000, 110, 160, 160, "SSH", ["TCP+token", "ssh -L", "remote ssh"], "#ffb800")}
  {arrow(150, 270, 150, 330)}
  {arrow(390, 270, 390, 330)}
  {arrow(630, 270, 630, 330)}
  {arrow(870, 270, 870, 330)}
  {arrow(1080, 270, 1080, 330)}
  {panel(200, 340, 800, 120, "aibtermd · CommandDispatcher", ["Unix socket ~/.aibterm/aibtermd.sock (0600) · optional TCP 127.0.0.1:7422 + auth.token", "SessionManager · LayoutEngine · CheckpointStore · Mailbox · HarnessRegistry"], "#00e5ff")}
  {arrow(400, 460, 400, 510)}
  {arrow(600, 460, 600, 510)}
  {arrow(800, 460, 800, 510)}
  {panel(120, 520, 280, 140, "PTY", ["portable-pty", "reader thread", "resize/write/kill"], "#38bdf8")}
  {panel(460, 520, 280, 140, "VT", ["ghostty-vt 0.9", "screen text", "snapshot encode"], "#00e5ff")}
  {panel(800, 520, 280, 140, "Harness", ["shell/claude/…", "detect-only stubs", "spawn + signal"], "#00ff9d")}
'''
    out = EXAMPLES / "architecture-overview.svg"
    write_svg(out, body, 1200, 720)
    svg_to_png(out, EXAMPLES / "architecture-overview.png", 1200)


def render_workflow_session() -> None:
    steps = [
        (60, "1. start", "aibtermd", "#00e5ff"),
        (280, "2. create", "session create", "#38bdf8"),
        (500, "3. write", "printf ok", "#00e5ff"),
        (720, "4. read", "session screen", "#00ff9d"),
        (940, "5. checkpoint", "create/restore", "#ffb800"),
    ]
    cards = []
    for x, title, detail, color in steps:
        cards.append(panel(x, 140, 180, 120, title, [detail], color))
    arrows = "".join(arrow(x + 180, 200, x + 220, 200) for x, *_ in steps[:-1])
    body = f'''
  <defs>
    <marker id="arrow" markerWidth="10" markerHeight="10" refX="8" refY="3" orient="auto">
      <path d="M0,0 L8,3 L0,6 Z" fill="#38bdf8"/>
    </marker>
  </defs>
  <rect width="1200" height="420" fill="url(#bg-grad)"/>
  <rect width="1200" height="420" fill="url(#major-grid)"/>
  <text x="40" y="48" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="26" font-weight="700">workflow · session roundtrip</text>
  <text x="40" y="78" fill="#94a3b8" font-family="{FONT_SANS}" font-size="15">Verified by crates/aibterm-daemon/tests/daemon_roundtrip.rs</text>
  {"".join(cards)}
  {arrows}
  <text x="60" y="340" fill="#00ff9d" font-family="{FONT_MONO}" font-size="16">expected screen contains: aibterm-ok / cli-ok</text>
  <text x="60" y="370" fill="#94a3b8" font-family="{FONT_MONO}" font-size="14">./scripts/verify.sh --quick · cargo test -p aibterm-daemon --test daemon_roundtrip</text>
'''
    out = EXAMPLES / "workflow-session-roundtrip.svg"
    write_svg(out, body, 1200, 420)
    svg_to_png(out, EXAMPLES / "workflow-session-roundtrip.png", 1200)


def render_workflow_ssh() -> None:
    body = f'''
  <defs>
    <marker id="arrow" markerWidth="10" markerHeight="10" refX="8" refY="3" orient="auto">
      <path d="M0,0 L8,3 L0,6 Z" fill="#38bdf8"/>
    </marker>
  </defs>
  <rect width="1200" height="420" fill="url(#bg-grad)"/>
  <rect width="1200" height="420" fill="url(#major-grid)"/>
  <text x="40" y="48" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="26" font-weight="700">workflow · SSH remote</text>
  {panel(60, 110, 320, 200, "remote host", ["aibtermd --listen", "127.0.0.1:7422", "auth.token written", "~/.aibterm/"], "#ffb800")}
  {panel(440, 110, 320, 200, "SSH tunnel", ["ssh -L 7422:…", "or aibterm remote ssh", "user@host", "local forward only"], "#38bdf8")}
  {panel(820, 110, 320, 200, "local client", ["AIBTERM_TCP=…", "AIBTERM_TOKEN=…", "aibterm status", "CLI / TUI / MCP"], "#00ff9d")}
  {arrow(380, 210, 440, 210)}
  {arrow(760, 210, 820, 210)}
  <text x="60" y="360" fill="#94a3b8" font-family="{FONT_MONO}" font-size="14">TCP requires auth token · Unix socket remains local-user only (0600)</text>
'''
    out = EXAMPLES / "workflow-ssh-remote.svg"
    write_svg(out, body, 1200, 420)
    svg_to_png(out, EXAMPLES / "workflow-ssh-remote.png", 1200)


def render_capability_matrix() -> None:
    rows = [
        ("DaemonStatus / Help", "CLI · TUI · GUI · MCP", "PASS"),
        ("Session CRUD + screen", "CLI · TUI · GUI · MCP", "PASS"),
        ("Layout Tile/Stack/Grid", "CLI · TUI · GUI · MCP", "PASS"),
        ("Checkpoint create/restore", "CLI · TUI · GUI · MCP", "PASS"),
        ("Mailbox send/recv", "CLI · MCP", "PASS"),
        ("Harness spawn (phase1)", "shell · claude · cursor · opencode", "PASS"),
        ("SSH TCP + token", "remote ssh helper", "PASS"),
        ("Right-click / DnD", "TUI mouse · GUI", "PASS"),
    ]
    lines = [
        f'<text x="40" y="48" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="26" font-weight="700">capability matrix · Phase 1</text>',
        f'<rect width="1200" height="560" fill="url(#bg-grad)"/>',
        f'<rect width="1200" height="560" fill="url(#major-grid)"/>',
        f'<text x="40" y="48" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="26" font-weight="700">capability matrix · Phase 1</text>',
        f'<text x="60" y="110" fill="#00e5ff" font-family="{FONT_MONO}" font-size="14">CAPABILITY</text>',
        f'<text x="480" y="110" fill="#00e5ff" font-family="{FONT_MONO}" font-size="14">SURFACES</text>',
        f'<text x="980" y="110" fill="#00e5ff" font-family="{FONT_MONO}" font-size="14">GATE</text>',
    ]
    # rebuild body cleanly
    cards = []
    for i, (cap, surfaces, gate) in enumerate(rows):
        y = 130 + i * 48
        cards.append(
            f'<rect x="40" y="{y}" width="1120" height="40" rx="8" fill="#0b1428" fill-opacity="0.9" stroke="#00e5ff" stroke-opacity="0.35"/>'
            f'<text x="60" y="{y + 26}" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="15">{cap}</text>'
            f'<text x="480" y="{y + 26}" fill="#94a3b8" font-family="{FONT_MONO}" font-size="14">{surfaces}</text>'
            f'<text x="980" y="{y + 26}" fill="#00ff9d" font-family="{FONT_MONO}" font-size="15">{gate}</text>'
        )
    body = f'''
  <rect width="1200" height="560" fill="url(#bg-grad)"/>
  <rect width="1200" height="560" fill="url(#major-grid)"/>
  <text x="40" y="48" fill="#f0f6fc" font-family="{FONT_MONO}" font-size="26" font-weight="700">capability matrix · Phase 1</text>
  <text x="40" y="78" fill="#94a3b8" font-family="{FONT_SANS}" font-size="15">Derived from aibterm-core Command enum + verify gates</text>
  <text x="60" y="110" fill="#00e5ff" font-family="{FONT_MONO}" font-size="14">CAPABILITY</text>
  <text x="480" y="110" fill="#00e5ff" font-family="{FONT_MONO}" font-size="14">SURFACES</text>
  <text x="980" y="110" fill="#00e5ff" font-family="{FONT_MONO}" font-size="14">GATE</text>
  {"".join(cards)}
'''
    out = EXAMPLES / "capability-matrix.svg"
    write_svg(out, body, 1200, 560)
    svg_to_png(out, EXAMPLES / "capability-matrix.png", 1200)


def main() -> None:
    for d in (ASSETS, DOCS_ASSETS, ICONS, EXAMPLES):
        d.mkdir(parents=True, exist_ok=True)
    render_square_icon()
    render_hero_banner()
    render_category_icons()
    render_architecture()
    render_workflow_session()
    render_workflow_ssh()
    render_capability_matrix()
    print("rendered brand kit + diagrams → assets/ and docs/assets/")


if __name__ == "__main__":
    main()
