"""Helpers for the `perf` tier: measurement, recording and /proc sampling.

Budgets are regression guards, roughly ten times what a quiet 24-core machine
measures with a release build. `AIBTERM_PERF_BUDGET_SCALE` loosens every
absolute budget; debug binaries are loosened further and labelled as such.
Durable writes are measured on a real filesystem: the daemon's data directory
lives under `target/perf/`, because a tmpfs `/tmp` makes fsync free.
"""

from __future__ import annotations

import fcntl
import importlib.util
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path

import pytest

# Sibling test files do `from conftest import ...`, and this module takes over
# the name `conftest` once collected, so re-export the shared helpers.
_spec = importlib.util.spec_from_file_location(
    "aib_shared_conftest", Path(__file__).resolve().parent.parent / "conftest.py"
)
_shared = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_shared)

REPO = _shared.REPO
BINARIES = _shared.BINARIES
ALL_BINARIES = _shared.ALL_BINARIES
HARNESS_NAMES = _shared.HARNESS_NAMES
Rpc = _shared.Rpc
Sandbox = _shared.Sandbox
Mcp = _shared.Mcp
wait_for = _shared.wait_for

PERF_DIR = REPO / "target" / "perf"
RESULTS = PERF_DIR / "results.json"
CLK_TCK = os.sysconf("SC_CLK_TCK")


class Recorder:
    def __init__(self, bin_dir: Path, data_dir: Path):
        self.profile = "debug" if bin_dir.name == "debug" else "release"
        self.scale = float(os.environ.get("AIBTERM_PERF_BUDGET_SCALE", "1"))
        if self.profile == "debug":
            self.scale *= 5
        self.fstype = _fstype(data_dir)

    def budget(self, value: float) -> float:
        """An absolute upper bound, loosened for slow or debug runs."""
        return value * self.scale

    def __call__(self, metric: str, value: float, unit: str, **extra) -> None:
        entry = {
            "metric": metric,
            "value": round(value, 4),
            "unit": unit,
            "load1": round(os.getloadavg()[0], 2),
            "cores": os.cpu_count(),
            "profile": self.profile,
            "fs": self.fstype,
            "time": time.strftime("%Y-%m-%dT%H:%M:%S"),
            **extra,
        }
        PERF_DIR.mkdir(parents=True, exist_ok=True)
        with open(PERF_DIR / "results.lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            try:
                entries = json.loads(RESULTS.read_text())
            except (OSError, ValueError):
                entries = []
            entries.append(entry)
            RESULTS.write_text(json.dumps(entries[-5000:], indent=1))
        notes = " ".join(f"{k}={v}" for k, v in extra.items())
        print(f"PERF {metric:<44} {value:>12.3f} {unit:<8} {notes}")

    def latency(self, metric: str, samples: list[float], **extra) -> dict:
        """Record p50/p95/p99 of samples given in seconds; returns them in ms."""
        ordered = sorted(samples)
        pick = lambda q: ordered[min(len(ordered) - 1, int(q * len(ordered)))] * 1000
        out = {"p50": pick(0.50), "p95": pick(0.95), "p99": pick(0.99)}
        self(
            metric,
            out["p50"],
            "ms",
            p95=round(out["p95"], 4),
            p99=round(out["p99"], 4),
            n=len(ordered),
            **extra,
        )
        return out


def _fstype(path: Path) -> str:
    best, kind = "", "unknown"
    try:
        for line in Path("/proc/mounts").read_text().splitlines():
            _, mount, fs = line.split()[:3]
            if len(mount) > len(best) and (
                str(path) == mount or str(path).startswith(mount.rstrip("/") + "/")
            ):
                best, kind = mount, fs
    except OSError:
        pass
    return kind


@pytest.fixture
def box(bin_dir):
    """A sandbox (not yet started) whose daemon state is on a real filesystem."""
    sandbox = Sandbox(bin_dir)
    PERF_DIR.mkdir(parents=True, exist_ok=True)
    data = Path(tempfile.mkdtemp(prefix="d-", dir=PERF_DIR))
    sandbox.home = data
    sandbox.env["AIBTERM_HOME"] = str(data)
    sandbox.data = data
    try:
        yield sandbox
    finally:
        sandbox.cleanup()
        shutil.rmtree(data, ignore_errors=True)


@pytest.fixture
def record(bin_dir):
    PERF_DIR.mkdir(parents=True, exist_ok=True)
    return Recorder(bin_dir, PERF_DIR.resolve())


def timed(fn, count: int) -> list[float]:
    samples = []
    for _ in range(count):
        start = time.perf_counter()
        fn()
        samples.append(time.perf_counter() - start)
    return samples


def cpu_secs(pid: int) -> float:
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / CLK_TCK


def proc_status(pid: int, key: str) -> int:
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith(key + ":"):
            return int(line.split()[1])
    raise KeyError(key)


def usage(pid: int) -> dict:
    return {
        "rss_kb": proc_status(pid, "VmRSS"),
        "threads": proc_status(pid, "Threads"),
        "fds": len(os.listdir(f"/proc/{pid}/fd")),
    }


def children(pid: int) -> list[str]:
    """State letter of every direct child of `pid`."""
    states = []
    for entry in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = entry.read_text().rsplit(")", 1)[1].split()
        except OSError:
            continue
        if int(fields[1]) == pid:
            states.append(fields[0])
    return states


def spawn_until_ready(sandbox: Sandbox, timeout: float = 30.0) -> float:
    """Start the daemon; seconds from spawn to the first answered request."""
    with open(sandbox.root / "daemon.stderr", "ab") as stderr:
        start = time.perf_counter()
        sandbox.proc = subprocess.Popen(
            [sandbox.binary("aibtermd")],
            env=sandbox.env,
            cwd=sandbox.work,
            stdin=subprocess.DEVNULL,
            stdout=stderr,
            stderr=stderr,
        )
    while True:
        assert sandbox.proc.poll() is None, sandbox.stderr_text()
        try:
            with sandbox.rpc(timeout=timeout) as rpc:
                assert rpc.call("daemon_status")["ok"] == "daemon_status"
            return time.perf_counter() - start
        except (OSError, ConnectionError):
            assert time.perf_counter() - start < timeout, "daemon never answered"
            time.sleep(0.001)


def screen_text(rpc: Rpc, sid: str) -> str:
    return rpc.call("session_read_screen", id=sid, mode="plain")["text"]


def run_in(rpc: Rpc, sid: str, line: str) -> None:
    result = rpc.call("session_write", id=sid, data=line + "\n")
    assert result["ok"] != "error", result
