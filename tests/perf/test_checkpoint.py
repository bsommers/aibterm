"""Checkpoint create, restore, list and gc against scrollback and count."""

from __future__ import annotations

import statistics
import time

from conftest import run_in, screen_text, timed, wait_for


def _fill(rpc, sid: str, raw_bytes: int) -> None:
    run_in(rpc, sid, f"head -c {raw_bytes} /dev/urandom | base64; echo FIL''LED")
    wait_for(lambda: "FILLED" in screen_text(rpc, sid), 60, what="scrollback")


def _create(rpc, sid: str) -> str:
    result = rpc.call("checkpoint_create", session_id=sid, label="p", agent_meta={})
    assert result["ok"] == "checkpoint", result
    return result["id"]


def test_create_and_restore_against_scrollback(box, record):
    box.start()
    costs = {}
    with box.rpc(timeout=60) as rpc:
        for label, raw in (("empty", 0), ("1mb", 750_000), ("8mb", 6_000_000)):
            sid = box.new_session(rpc)
            if raw:
                _fill(rpc, sid, raw)
            else:
                time.sleep(0.3)
            ids = []
            create = statistics.median(timed(lambda: ids.append(_create(rpc, sid)), 5))
            size = (box.data / "checkpoints" / f"{ids[-1]}.json").stat().st_size
            restored = []
            restore = statistics.median(
                timed(
                    lambda: restored.append(
                        rpc.call("checkpoint_restore", checkpoint_id=ids[-1])
                    ),
                    3,
                )
            )
            assert all(r["ok"] == "session" for r in restored), restored
            for result in restored:
                rpc.call("session_kill", id=result["id"])
            rpc.call("session_kill", id=sid)
            record(f"checkpoint.create_{label}", create * 1000, "ms", file_bytes=size)
            record(f"checkpoint.restore_{label}", restore * 1000, "ms")
            costs[label] = (create, restore, size)
    # Quiet release: tens of ms even with full scrollback.
    assert costs["8mb"][0] < record.budget(2.0)
    assert costs["8mb"][1] < record.budget(2.0)


def test_list_and_gc_against_count(box, record):
    box.start()
    costs = {}
    with box.rpc(timeout=60) as rpc:
        sid = box.new_session(rpc)
        time.sleep(0.3)
        made = 0
        for count in (10, 50, 200):
            while made < count:
                _create(rpc, sid)
                made += 1
            listing = statistics.median(
                timed(lambda: rpc.call("checkpoint_list", session_id=None), 20)
            )
            gc = statistics.median(
                timed(lambda: rpc.call("checkpoint_gc", max_per_session=1000), 10)
            )
            record(f"checkpoint.list_{count}", listing * 1000, "ms")
            record(f"checkpoint.gc_noop_{count}", gc * 1000, "ms")
            costs[count] = (listing, gc)
    # Linear is 4x from 50 to 200.
    assert costs[200][0] < 12 * costs[50][0] + 0.005
    assert costs[200][1] < 12 * costs[50][1] + 0.005
