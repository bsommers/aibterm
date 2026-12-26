# Testing

[← Docs hub](README.md)

## Setup

Install the [build prerequisites](running.md#prerequisites). Use `python3 -m venv .venv` outside the checkout or another preferred Python environment. Install `pytest` there and set `PYTHON` to that interpreter if it differs from `python3`. The runner writes `target/verify/summary.tsv` and one log per stage. A partial run keeps earlier results for other stages. Run `./scripts/verify.sh` for a fresh full summary.

## Quick gate

```bash
./scripts/verify.sh --quick
```

Runs: `fmt` (`cargo fmt --check`), `lint` (`clippy -D warnings`), `smoke:smoke_core`, `unit` (`cargo test --workspace --lib --bins`), and `unit:test_docs_assets`.

## Integration

```bash
./scripts/verify.sh --only integration:daemon_roundtrip
# or
cargo test -p aibterm-daemon --test daemon_roundtrip
```

Spawns `aibtermd` on a tempfile socket and exercises create/write/screen/mailbox/checkpoint/layout/harness.

## Asset integrity

```bash
python3 - <<'PY'
from pathlib import Path
import re, xml.etree.ElementTree as ET
root = Path('docs')
index = root / 'index.html'
html = index.read_text()
for attr in re.findall(r'(?:src|href)="([^"#]+)"', html):
    if attr.startswith(('http://','https://','mailto:','javascript:')): continue
    target = (root / attr).resolve()
    assert target.exists(), attr
PNG=b'\x89PNG\r\n\x1a\n'
for svg in (root/'assets').rglob('*.svg'):
    ET.fromstring(svg.read_text())
    png = svg.with_suffix('.png')
    if png.exists():
        assert png.read_bytes()[:8]==PNG, png
print('docs links + svg/png OK')
PY
```

## Manual surfaces

| Surface | Smoke |
|---------|-------|
| CLI | `aibterm status` after daemon start |
| TUI | `aibterm tui` → Ctrl-b then `?` for help |
| GUI | `aibterm gui` → Help menu |
| MCP | `echo '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' \| aibterm-mcp` |
