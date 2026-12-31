"""Shared fixtures for the black-box tiers (system, stress, torture, security).

Everything runs against real binaries in an isolated data directory with a
private PATH, so no test can reach a user's daemon or a real agent CLI.
Only the standard library and pytest are used.
"""

from __future__ import annotations

import json
import os
import select
import shutil
import signal
import socket
import subprocess
import tempfile
import time
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent
BINARIES = ("aibtermd", "aibterm", "aibterm-mcp")
ALL_BINARIES = BINARIES + ("aibterm-tui", "aibterm-gui", "aibterm-shim")
HARNESS_NAMES = ("claude", "codex", "cursor-agent", "opencode", "grok", "agy", "pi", "devin")


def _has_binaries(directory: Path) -> bool:
    return all((directory / name).is_file() for name in BINARIES)


@pytest.fixture(scope="session")
def bin_dir() -> Path:
    """$AIBTERM_BIN_DIR, else target/{release,debug}, else one cargo build."""
    explicit = os.environ.get("AIBTERM_BIN_DIR")
    if explicit:
        path = Path(explicit).resolve()
        assert _has_binaries(path), f"AIBTERM_BIN_DIR={path} lacks {BINARIES}"
        return path
    for profile in ("release", "debug"):
        path = REPO / "target" / profile
        if _has_binaries(path) and (path / "aibterm-tui").is_file():
            return path
    cmd = ["cargo", "build", "-q"]
    for package in ("aibterm-daemon", "aibterm-cli", "aibterm-mcp", "aibterm-tui"):
        cmd += ["-p", package]
    subprocess.run(cmd, cwd=REPO, check=True, timeout=1800)
    path = REPO / "target" / "debug"
    assert _has_binaries(path), f"cargo build did not produce {BINARIES}"
    return path


def wait_for(predicate, timeout: float = 10.0, interval: float = 0.02, what: str = ""):
    """Poll until `predicate()` is truthy and return that value."""
    deadline = time.monotonic() + timeout
    while True:
        value = predicate()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise AssertionError(f"timed out after {timeout}s waiting for {what}")
        time.sleep(interval)


class Rpc:
    """One NDJSON protocol connection, for what the CLI cannot express."""

    def __init__(self, unix=None, tcp=None, token=None, timeout: float = 20.0):
        if tcp:
            self.sock = socket.create_connection(tcp, timeout=timeout)
        else:
            self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.sock.settimeout(timeout)
            self.sock.connect(str(unix))
        self.token = token
        self.next_id = 0
        self.reader = self.sock.makefile("rb")

    def send_raw(self, data: bytes) -> None:
        self.sock.sendall(data)

    def recv(self) -> dict:
        line = self.reader.readline()
        if not line:
            raise ConnectionError("daemon closed the connection")
        return json.loads(line)["result"]

    def call(self, cmd: str, **fields) -> dict:
        self.next_id += 1
        request = {"v": 1, "id": self.next_id, "auth": self.token}
        request["cmd"] = {"cmd": cmd, **fields}
        self.send_raw(json.dumps(request).encode() + b"\n")
        return self.recv()

    def close(self) -> None:
        self.reader.close()
        self.sock.close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


class Sandbox:
    """An isolated AIBTERM_HOME, socket, PATH and (optionally) daemon."""

    def __init__(self, bin_dir: Path):
        base = tempfile.gettempdir()
        if len(base) > 75:  # sun_path is limited to 108 bytes
            base = "/tmp"
        self.root = Path(tempfile.mkdtemp(prefix="aib-", dir=base))
        self.home = self.root / "h"
        self.sock = self.root / "s"
        self.path_dir = self.root / "bin"
        self.work = self.root / "w"
        for directory in (self.path_dir, self.work, self.root / "u"):
            directory.mkdir()
        self.bin_dir = bin_dir
        for name in ALL_BINARIES:
            if (bin_dir / name).is_file():
                (self.path_dir / name).symlink_to(bin_dir / name)
            else:  # `doctor` only checks that the GUI and the shim are on PATH
                self.stub(name, "exit 1")
        # Stubs shadow any real agent CLI in the system directories.
        for name in HARNESS_NAMES:
            self.stub(name, "exec /bin/sh")
        self.env = {
            "AIBTERM_HOME": str(self.home),
            "AIBTERM_SOCK": str(self.sock),
            "HOME": str(self.root / "u"),
            "PATH": f"{self.path_dir}:/usr/bin:/bin",
            "SHELL": "/bin/sh",
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
        }
        self.proc = None

    def stub(self, name: str, body: str) -> Path:
        path = self.path_dir / name
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)
        return path

    def binary(self, name: str) -> str:
        return str(self.bin_dir / name)

    # -- daemon ---------------------------------------------------------

    def start(self, *args: str, env=None, timeout: float = 20.0) -> "Sandbox":
        assert self.proc is None or self.proc.poll() is not None
        stderr = open(self.root / "daemon.stderr", "ab")
        try:
            self.proc = subprocess.Popen(
                [self.binary("aibtermd"), *args],
                env={**self.env, **(env or {})},
                cwd=self.work,
                stdin=subprocess.DEVNULL,
                stdout=stderr,
                stderr=stderr,
            )
        finally:
            stderr.close()
        wait_for(self._ready, timeout, what="daemon readiness")
        return self

    def _ready(self) -> bool:
        if self.proc.poll() is not None:
            raise AssertionError(
                f"aibtermd exited {self.proc.returncode}: {self.stderr_text()}"
            )
        probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            probe.connect(str(self.sock))
            return True
        except OSError:
            return False
        finally:
            probe.close()

    def stderr_text(self) -> str:
        path = self.root / "daemon.stderr"
        return path.read_text(errors="replace")[-4000:] if path.exists() else ""

    def kill(self, sig: int = signal.SIGKILL) -> None:
        """Signal the daemon this sandbox started and reap it."""
        if self.proc is None:
            return
        if self.proc.poll() is None:
            self.proc.send_signal(sig)
            try:
                self.proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=15)
        self.proc = None

    def stall(self) -> None:
        """SIGSTOP the daemon and wait until every one of its threads stopped."""
        self.proc.send_signal(signal.SIGSTOP)
        tasks = Path(f"/proc/{self.proc.pid}/task")
        wait_for(
            lambda: all(
                t.read_text().rsplit(")", 1)[1].split()[0] == "T"
                for t in tasks.glob("*/stat")
            ),
            what="the daemon to stop",
        )

    def resume(self) -> None:
        self.proc.send_signal(signal.SIGCONT)

    def pids(self) -> list[int]:
        """Processes carrying this sandbox's AIBTERM_HOME (Linux only)."""
        marker = f"AIBTERM_HOME={self.home}\0".encode()
        found = []
        for entry in Path("/proc").glob("[0-9]*"):
            try:
                environ = (entry / "environ").read_bytes()
            except OSError:
                continue
            if marker in environ and int(entry.name) != os.getpid():
                found.append(int(entry.name))
        return found

    def cleanup(self) -> None:
        try:
            self.kill(signal.SIGTERM)
        finally:
            for pid in self.pids():
                try:
                    os.kill(pid, signal.SIGKILL)
                except OSError:
                    pass
            shutil.rmtree(self.root, ignore_errors=True)

    # -- clients --------------------------------------------------------

    def cli(self, *args: str, env=None, timeout: float = 30.0, check=None, cwd=None):
        """Run `aibterm`; `check=True` requires exit 0, `False` non-zero."""
        done = subprocess.run(
            [self.binary("aibterm"), *args],
            env={**self.env, **(env or {})},
            cwd=cwd or self.work,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=timeout,
        )
        if check is not None:
            assert (done.returncode == 0) is check, (
                f"aibterm {' '.join(args)} exited {done.returncode}\n"
                f"stdout: {done.stdout[-2000:]}\nstderr: {done.stderr[-2000:]}"
            )
        return done

    def json(self, *args: str, **kwargs):
        return json.loads(self.cli(*args, check=True, **kwargs).stdout)

    def rpc(self, **kwargs) -> Rpc:
        return Rpc(unix=self.sock, **kwargs)

    def new_session(self, rpc: Rpc, **fields) -> str:
        fields = {
            "cwd": str(self.work),
            "cols": 80,
            "rows": 24,
            "shell": None,
            **fields,
        }
        result = rpc.call("session_create", **fields)
        assert result["ok"] == "session", result
        return result["id"]


class Mcp:
    """A newline-delimited JSON-RPC client for `aibterm-mcp` on stdio."""

    def __init__(self, sandbox: Sandbox, env=None):
        self.proc = subprocess.Popen(
            [sandbox.binary("aibterm-mcp")],
            env={**sandbox.env, **(env or {})},
            cwd=sandbox.work,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        self.buffer = b""
        self.next_id = 0

    def send(self, line) -> None:
        if not isinstance(line, bytes):
            line = json.dumps(line).encode()
        self.proc.stdin.write(line + b"\n")
        self.proc.stdin.flush()

    def recv(self, timeout: float = 30.0) -> dict:
        deadline = time.monotonic() + timeout
        fd = self.proc.stdout.fileno()
        while b"\n" not in self.buffer:
            left = deadline - time.monotonic()
            if left <= 0 or not select.select([fd], [], [], left)[0]:
                raise AssertionError(f"no MCP response within {timeout}s")
            chunk = os.read(fd, 65536)
            if not chunk:
                raise AssertionError(f"aibterm-mcp closed stdout ({self.proc.poll()})")
            self.buffer += chunk
        line, self.buffer = self.buffer.split(b"\n", 1)
        return json.loads(line)

    def request(self, method: str, params=None, timeout: float = 30.0) -> dict:
        self.next_id += 1
        message = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            message["params"] = params
        self.send(message)
        response = self.recv(timeout)
        assert response["id"] == self.next_id, response
        return response

    def initialize(self) -> dict:
        result = self.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "pytest", "version": "0"},
            },
        )["result"]
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return result

    def tool(self, name: str, arguments=None, timeout: float = 30.0):
        """Return `(failed, text)` for one tools/call."""
        response = self.request(
            "tools/call", {"name": name, "arguments": arguments or {}}, timeout
        )
        if "error" in response:
            return True, response["error"]["message"]
        result = response["result"]
        return bool(result.get("isError")), result["content"][0]["text"]

    def ok(self, name: str, arguments=None):
        failed, text = self.tool(name, arguments)
        assert not failed, f"{name}({arguments}) failed: {text}"
        return json.loads(text)

    def close(self) -> None:
        if self.proc.poll() is None:
            try:
                self.proc.stdin.close()
                self.proc.wait(timeout=10)
            except (OSError, subprocess.TimeoutExpired):
                self.proc.kill()
                self.proc.wait(timeout=10)
        self.proc.stdout.close()


@pytest.fixture
def sandbox(bin_dir):
    box = Sandbox(bin_dir)
    try:
        yield box
    finally:
        box.cleanup()


@pytest.fixture
def daemon(sandbox):
    return sandbox.start()


@pytest.fixture
def mcp_factory(sandbox):
    clients = []

    def make(env=None) -> Mcp:
        client = Mcp(sandbox, env)
        clients.append(client)
        return client

    yield make
    for client in clients:
        client.close()
