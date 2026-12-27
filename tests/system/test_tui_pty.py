"""Drive `aibterm-tui` through a pseudo-terminal, as a person would."""

from __future__ import annotations

import fcntl
import os
import re
import select
import struct
import subprocess
import termios
import time

import pytest

PREFIX = b"\x02"  # Ctrl-b
ESCAPES = re.compile(rb"\x1b\[([?0-9;<>=]*)([ -/]*[@-~])|\x1b[^\[]|([^\x1b])", re.S)


class Terminal:
    """A TUI on a pty plus just enough of a VT to read what it drew."""

    def __init__(self, box, cols=100, rows=30, args=()):
        self.master, self.slave = os.openpty()
        self.raw = b""
        self.resize(cols, rows)
        self.before = termios.tcgetattr(self.slave)

        def controlling_tty():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.proc = subprocess.Popen(
            [box.binary("aibterm-tui"), *args],
            env=box.env,
            cwd=box.work,
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            preexec_fn=controlling_tty,
        )

    def resize(self, cols, rows):
        self.cols, self.rows = cols, rows
        size = struct.pack("HHHH", rows, cols, 0, 0)
        fcntl.ioctl(self.master, termios.TIOCSWINSZ, size)

    def pump(self, seconds=0.1):
        deadline = time.monotonic() + seconds
        while (left := deadline - time.monotonic()) > 0:
            if not select.select([self.master], [], [], left)[0]:
                break
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                break
            if not chunk:
                break
            self.raw += chunk

    def text(self) -> str:
        grid = [[" "] * 300 for _ in range(100)]
        row = col = 0
        decoded = self.raw.decode("utf-8", "replace").encode()
        for match in ESCAPES.finditer(decoded):
            params, final, byte = match.groups()
            if final == b"H":
                parts = (params.decode() or "1;1").split(";")
                row, col = int(parts[0] or 1) - 1, int((parts + ["1"])[1] or 1) - 1
            elif final == b"J" and params == b"2":
                grid = [[" "] * 300 for _ in range(100)]
            elif byte == b"\n":
                row += 1
            elif byte == b"\r":
                col = 0
            elif byte and byte[0] >= 0x20 and not 0x80 <= byte[0] < 0xC0:
                start = match.start()
                width = 1 if byte[0] < 0x80 else 2 + (byte[0] >= 0xE0)
                width += byte[0] >= 0xF0
                if row < 100 and col < 300:
                    grid[row][col] = decoded[start : start + width].decode(
                        "utf-8", "replace"
                    )
                col += 1
        return "\n".join("".join(line).rstrip() for line in grid[: self.rows])

    def expect(self, needle: str, timeout=10.0):
        deadline = time.monotonic() + timeout
        while needle not in self.text():
            assert time.monotonic() < deadline, (
                f"{needle!r} never appeared (exit {self.proc.poll()}):\n{self.text()}"
            )
            self.pump(0.1)

    def keys(self, data: bytes):
        os.write(self.master, data)
        self.pump(0.3)

    def wait(self, timeout=10.0) -> int:
        deadline = time.monotonic() + timeout
        while self.proc.poll() is None:
            assert time.monotonic() < deadline, f"TUI did not exit:\n{self.text()}"
            self.pump(0.1)
        self.pump(0.2)
        return self.proc.returncode

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(timeout=10)
        os.close(self.master)
        os.close(self.slave)


@pytest.fixture
def terminal(sandbox):
    opened = []

    def make(**kwargs):
        opened.append(Terminal(sandbox, **kwargs))
        return opened[-1]

    yield make
    for term in opened:
        term.close()


def assert_restored(term):
    assert term.raw.rfind(b"\x1b[?1049l") > term.raw.rfind(b"\x1b[?1049h") >= 0
    assert termios.tcgetattr(term.slave) == term.before


def test_draws_help_and_quits_cleanly(daemon, terminal):
    term = terminal()
    term.expect("No sessions")
    term.keys(b"?")
    term.expect("Command palette")
    term.keys(b"\x1b")
    term.expect("No sessions")
    term.keys(b"q")
    assert term.wait() == 0
    assert_restored(term)


def test_chords_create_type_layout_and_quit(daemon, terminal):
    term = terminal()
    term.expect("No sessions")
    term.keys(PREFIX + b"n")

    def sessions():
        return daemon.json("session", "list")["sessions"]

    deadline = time.monotonic() + 10
    while not sessions():
        assert time.monotonic() < deadline, term.text()
        term.pump(0.2)
    term.keys(b"echo tui-$((40+2))\r")
    term.expect("tui-42")
    term.keys(PREFIX + b"?")
    term.expect("Command palette")
    term.keys(b"?")
    term.keys(PREFIX + b"w")
    term.expect("layout saved")
    term.keys(PREFIX + b"c")
    deadline = time.monotonic() + 10
    while not daemon.json("checkpoint", "list")["checkpoints"]:
        assert time.monotonic() < deadline, term.text()
        term.pump(0.2)
    term.keys(PREFIX + b"q")
    assert term.wait() == 0
    assert_restored(term)
    assert len(sessions()) == 1, "quitting the client must leave the session"


def test_resize_storm_does_not_crash(daemon, terminal):
    daemon.cli("session", "create", check=True)
    term = terminal()
    term.expect("Ctrl-b")
    for cols, rows in [(40, 10), (10, 4), (1, 1), (200, 60), (3, 40), (100, 30)]:
        term.resize(cols, rows)
        term.pump(0.4)
        assert term.proc.poll() is None, term.text()
    term.keys(PREFIX + b"?")
    term.expect("Command palette")
    daemon.cli("status", check=True)
    term.keys(b"?")
    term.keys(PREFIX + b"q")
    assert term.wait() == 0
    assert_restored(term)


def test_daemon_loss_is_recovered_and_quit_still_restores(daemon, terminal):
    term = terminal()
    term.expect("No sessions")
    daemon.kill()
    # The TUI starts a replacement daemon; the "lost" notice may be too brief to see.
    term.expect("reconnected", timeout=20)
    daemon.cli("status", check=True)
    term.keys(b"q")
    assert term.wait() == 0
    assert_restored(term)


def test_without_daemon_fails_with_a_message(sandbox, terminal):
    term = terminal()
    assert term.wait(timeout=30) != 0
    assert b"Error" in term.raw
    assert termios.tcgetattr(term.slave) == term.before
