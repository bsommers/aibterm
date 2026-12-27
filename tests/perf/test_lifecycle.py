"""Daemon cold start and restart, per-session cost, and idle CPU."""

from __future__ import annotations

import time

import pytest

from conftest import children, cpu_secs, spawn_until_ready, usage, wait_for


def test_cold_start(box, record):
    samples = []
    for _ in range(10):
        samples.append(spawn_until_ready(box))
        box.kill(15)
    got = record.latency("start.cold_to_first_reply", samples)
    # Quiet release median is about 10 ms; 500 ms means startup is blocking.
    assert got["p50"] < record.budget(500)


def test_restart_with_50_sessions(box, record):
    box.start()
    with box.rpc() as rpc:
        for _ in range(50):
            box.new_session(rpc)
    box.kill(15)

    start = time.perf_counter()
    ready = spawn_until_ready(box)
    with box.rpc() as rpc:
        wait_for(
            lambda: rpc.call("daemon_status")["session_count"] == 50,
            60,
            what="50 restored sessions",
        )
        restored = time.perf_counter() - start
    record("start.restart50_first_reply", ready * 1000, "ms")
    record("start.restart50_restored", restored * 1000, "ms")
    # Quiet release: a few hundred ms to spawn 50 shells serially.
    assert restored < record.budget(10)


@pytest.mark.parametrize("count", [50, 100])
def test_session_cost(box, record, count):
    box.start()
    pid = box.proc.pid
    with box.rpc(timeout=60) as rpc:
        # One warm-up session so lazily started pool threads are in the baseline.
        rpc.call("session_kill", id=box.new_session(rpc))
        time.sleep(0.5)
        base = usage(pid)
        start = time.perf_counter()
        ids = [box.new_session(rpc) for _ in range(count)]
        create = time.perf_counter() - start
        time.sleep(1.0)  # let the shells print their prompts
        full = usage(pid)
        start = time.perf_counter()
        for sid in ids:
            assert rpc.call("session_kill", id=sid)["ok"] != "error"
        kill = time.perf_counter() - start

    def settled():
        now = usage(pid)
        return now["threads"] <= base["threads"] + 8 and now["fds"] <= base["fds"] + 4

    try:
        wait_for(settled, 30, what="threads and fds to return to baseline")
    finally:
        after = usage(pid)
        tag = f"sessions{count}"
        record(f"{tag}.create_each", create / count * 1000, "ms")
        record(f"{tag}.kill_each", kill / count * 1000, "ms")
        for key in ("rss_kb", "threads", "fds"):
            record(
                f"{tag}.{key}_per_session",
                (full[key] - base[key]) / count,
                key,
                base=base[key],
                full=full[key],
                after=after[key],
            )
        record(f"{tag}.zombies_after_kill", children(pid).count("Z"), "procs")
    per = {key: (full[key] - base[key]) / count for key in full}
    # Quiet release: a create takes 7-20 ms (PTY spawn plus journal fsync), a
    # kill 55-140 ms; a session costs three
    # threads (worker, output reader, input writer), three fds and about 0.25 MB.
    assert create / count < record.budget(0.150)
    assert kill / count < record.budget(1.0)
    assert per["threads"] <= 4, per
    assert per["fds"] <= 8, per
    assert per["rss_kb"] < 8 * 1024, per
    # Freed memory may stay in the allocator, but not most of it.
    assert after["rss_kb"] - base["rss_kb"] < max(
        0.6 * (full["rss_kb"] - base["rss_kb"]), 30 * 1024
    ), (base, full, after)


@pytest.mark.parametrize("count", [0, 20, 100])
def test_idle_cpu(box, record, count):
    box.start()
    with box.rpc(timeout=60) as rpc:
        for _ in range(count):
            box.new_session(rpc)
    time.sleep(2.0)  # shell startup is not idle time
    window = 5.0
    before, start = cpu_secs(box.proc.pid), time.perf_counter()
    time.sleep(window)
    used = cpu_secs(box.proc.pid) - before
    percent = 100 * used / (time.perf_counter() - start)
    record(f"idle.cpu_percent_{count}_sessions", percent, "%core")
    # Session workers wake every 200 ms, the supervisor every 500 ms: well
    # under 1% of a core for 20 sessions. 5% (20% at 100) means busy-waiting.
    assert percent < record.budget(20 if count == 100 else 5)
