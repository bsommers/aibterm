"""Memory against terminal geometry; checkpoints in a large git tree."""

from __future__ import annotations

import base64
import shutil
import statistics
import subprocess
import time

import pytest

from conftest import proc_status, run_in, screen_text, timed, wait_for


def test_memory_against_geometry(box, record):
    box.start()
    pid = box.proc.pid
    with box.rpc(timeout=60) as rpc:
        rpc.call("session_kill", id=box.new_session(rpc))
        for cols, rows in ((80, 24), (300, 100), (1000, 1000)):
            before = proc_status(pid, "VmRSS")
            sid = box.new_session(rpc, cols=cols, rows=rows)
            run_in(rpc, sid, "echo RE''ADY")
            wait_for(lambda: "READY" in screen_text(rpc, sid), 30, what="shell")
            grown = (proc_status(pid, "VmRSS") - before) / 1024
            read = statistics.median(
                timed(
                    lambda: rpc.call("session_read_screen", id=sid, mode="styled"), 10
                )
            )
            record(f"geometry.rss_{cols}x{rows}", grown, "MiB")
            record(f"geometry.styled_read_{cols}x{rows}", read * 1000, "ms")
            rpc.call("session_kill", id=sid)
    # One million cells; 1 GiB would be 1 KiB per cell.
    assert grown < 1024


@pytest.mark.skipif(shutil.which("git") is None, reason="git not installed")
def test_checkpoint_in_a_large_git_tree(box, record):
    repo = box.root / "repo"
    for d in range(100):
        (repo / f"d{d}").mkdir(parents=True)
        for f in range(200):
            (repo / f"d{d}" / f"f{f}").write_text("x")
    git = ["git", "-C", str(repo), "-c", "user.name=p", "-c", "user.email=p@invalid"]
    for args in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "x"]):
        subprocess.run([*git, *args], check=True, env=box.env, timeout=60)
    box.start()
    with box.rpc(timeout=60) as rpc:
        costs = {}
        for label, cwd in (("no_git", box.work), ("git_20k_files", repo)):
            sid = box.new_session(rpc, cwd=str(cwd))
            time.sleep(0.3)
            costs[label] = statistics.median(
                timed(
                    lambda: rpc.call(
                        "checkpoint_create",
                        session_id=sid,
                        label="p",
                        agent_meta={},
                    ),
                    5,
                )
            )
            record(f"checkpoint.create_{label}", costs[label] * 1000, "ms")
    # The commit and branch are read from a few small files, whatever the tree size.
    assert costs["git_20k_files"] < record.budget(2.0)


def test_blocked_session_does_not_stall_others(box, record):
    """A program that never reads its input must not stall other sessions."""
    box.start()
    try:
        with box.rpc(timeout=20) as rpc:
            stuck = box.new_session(rpc)
            other = box.new_session(rpc)
            run_in(rpc, stuck, "stty raw -echo; echo RA''W; sleep 60")
            wait_for(lambda: "RAW" in screen_text(rpc, stuck), what="raw mode")
            data = base64.b64encode(b"x" * 500_000).decode()
            sent = rpc.call("session_write_bytes", id=stuck, data_b64=data)
            assert sent["ok"] != "error", sent
            time.sleep(0.5)

            def checkpoint_stuck():
                # Needs an answer from the stuck session's own worker.
                made = rpc.call(
                    "checkpoint_create", session_id=stuck, label="w", agent_meta={}
                )
                assert made["ok"] != "error", made

            samples = {
                "status": timed(lambda: rpc.call("daemon_status"), 200),
                "screen_other": timed(lambda: screen_text(rpc, other), 200),
                "screen_stuck": timed(lambda: screen_text(rpc, stuck), 200),
                "checkpoint_stuck": timed(checkpoint_stuck, 20),
            }
            # A checkpoint writes and syncs a file; behind a wedged worker it
            # would take seconds.
            budgets_ms = {"checkpoint_stuck": 1000}
            for name, values in samples.items():
                got = record.latency(f"wedged.{name}", values)
                assert got["p95"] < record.budget(budgets_ms.get(name, 50)), name
    finally:
        box.kill(9)


def test_empty_receives_do_not_retain_memory(box, record):
    box.start()
    pid = box.proc.pid
    name_bytes, count = 20_000, 2_000
    with box.rpc() as rpc:
        # Warm the request buffers before taking the baseline.
        for _ in range(count):
            rpc.call("mailbox_recv", agent="a" * name_bytes, wait_ms=0)
        before = proc_status(pid, "VmRSS")
        for i in range(count):
            name = f"{i:08d}" + "a" * (name_bytes - 8)
            got = rpc.call("mailbox_recv", agent=name, wait_ms=0)
            assert got["ok"] == "error" and "256 bytes" in got["message"], got
            got = rpc.call("mailbox_recv", agent=f"nobody-{i}", wait_ms=0)
            assert got["ok"] == "mail_empty", got
        grown = (proc_status(pid, "VmRSS") - before) / 1024
    record(
        "mail.rss_after_unknown_agent_recvs",
        grown,
        "MiB",
        names=count,
        name_bytes=name_bytes,
    )
    # 40 MB of names were sent and nothing was stored for any of them.
    assert grown < 15
