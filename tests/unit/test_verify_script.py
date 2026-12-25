"""Tests for scripts/verify.sh verdict separation and Cargo filter argument ordering."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VERIFY = ROOT / "scripts" / "verify.sh"


def _run_verify(out_dir: Path, *args: str) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["VERIFY_OUT"] = str(out_dir)
    return subprocess.run(
        [str(VERIFY), *args],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )


def test_quick_passes_despite_prior_failed_integration_and_history_is_preserved(
    tmp_path: Path,
) -> None:
    (tmp_path / "summary.tsv").write_text(
        "integration:daemon_roundtrip\tintegration\tFAIL\t12\n",
        encoding="utf-8",
    )

    res = _run_verify(tmp_path, "--only", "smoke:smoke_core")
    assert res.returncode == 0, res.stdout + res.stderr
    assert res.stdout.strip().startswith("PASS 1/1"), res.stdout
    assert (tmp_path / "STATUS").read_text(encoding="utf-8").strip() == "PASS"

    last = (tmp_path / "last.tsv").read_text(encoding="utf-8")
    assert "smoke:smoke_core\tsmoke\tPASS\t" in last
    assert "integration:daemon_roundtrip" not in last

    history = (tmp_path / "summary.tsv").read_text(encoding="utf-8")
    assert "integration:daemon_roundtrip\tintegration\tFAIL\t12" in history
    assert "smoke:smoke_core\tsmoke\tPASS\t" in history

    report = (tmp_path / "report.md").read_text(encoding="utf-8")
    assert "**Result (current run):**" in report
    assert "## Cumulative History" in report


def test_match_filter_passes_cargo_flag_before_separator(tmp_path: Path) -> None:
    res = _run_verify(
        tmp_path, "--only", "smoke:smoke_core", "--match", "protocol_roundtrip"
    )
    assert res.returncode == 0, res.stdout + res.stderr
    assert res.stdout.strip().startswith("PASS 1/1"), res.stdout
    log = (tmp_path / "smoke_smoke_core" / "log").read_text(encoding="utf-8")
    assert "Unrecognized option" not in log
