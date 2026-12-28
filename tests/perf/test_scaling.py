"""Cost against session count, and shutdown time."""

from __future__ import annotations

import signal
import statistics
import time

from conftest import timed

COUNTS = (1, 10, 50, 100)


def test_list_and_batched_screens_against_session_count(box, record):
    box.start()
    costs = {}
    with box.rpc(timeout=60) as rpc:
        ids = []
        for count in COUNTS:
            while len(ids) < count:
                ids.append(box.new_session(rpc))
            time.sleep(1.0)
            reads = [{"id": i, "mode": "plain"} for i in ids]
            styled = [{"id": i, "mode": "styled"} for i in ids]
            costs[count] = {}
            for name, call in {
                "session_list": lambda: rpc.call("session_list"),
                "screens_plain": lambda: rpc.call("screens_read", reads=reads),
                "screens_styled": lambda: rpc.call("screens_read", reads=styled),
                "health": lambda: rpc.call("daemon_health"),
            }.items():
                median = statistics.median(timed(call, 300))
                costs[count][name] = median
                record(f"scale.{name}_{count}", median * 1000, "ms")
    for name in costs[100]:
        # Linear growth is 10x from 10 to 100 sessions; 30x is superlinear.
        assert costs[100][name] < 30 * costs[10][name], name
        assert costs[100][name] < record.budget(0.020), name


def test_create_cost_does_not_grow_with_session_count(box, record):
    """Creating a session stays cheap as the session count grows."""
    # More sessions than the default limit allows.
    box.start(env={"AIBTERM_MAX_SESSIONS": "200"})
    with box.rpc(timeout=60) as rpc:
        samples = timed(lambda: box.new_session(rpc), 150)
    early = statistics.median(samples[5:30])
    late = statistics.median(samples[-25:])
    record("scale.create_at_5_to_30", early * 1000, "ms")
    record("scale.create_at_125_to_150", late * 1000, "ms")
    record("scale.journal_bytes_150", (box.data / "sessions.json").stat().st_size, "B")
    assert late < 4 * early + 0.010


def test_shutdown_with_100_sessions_is_prompt(box, record):
    """SIGTERM ends a daemon with 100 sessions without tearing them down one by one."""
    box.start()
    with box.rpc(timeout=60) as rpc:
        for _ in range(100):
            box.new_session(rpc)
    time.sleep(1.0)
    start = time.perf_counter()
    box.proc.send_signal(signal.SIGTERM)
    box.proc.wait(timeout=60)
    elapsed = time.perf_counter() - start
    record("scale.shutdown_100_sessions", elapsed * 1000, "ms")
    # Not scaled: one session after the other, each with a 50 ms pause, is 5 s on any machine.
    assert elapsed < 2.5
