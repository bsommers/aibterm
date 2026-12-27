"""PTY output through the VT emulator, and what other clients see meanwhile."""

from __future__ import annotations

import time

from conftest import cpu_secs, proc_status, run_in, screen_text, wait_for

RAW_BYTES = 120_000_000
# base64 with 76-column lines, each ended by CR LF after the tty translation.
ENCODED = RAW_BYTES * 4 // 3
ON_WIRE = ENCODED + 2 * (ENCODED // 76)


def _flood(box, record, sessions: int) -> None:
    box.start()
    pid = box.proc.pid
    with box.rpc(timeout=60) as rpc, box.rpc(timeout=60) as probe:
        ids = [box.new_session(rpc) for _ in range(sessions)]
        idle = box.new_session(rpc)
        time.sleep(0.5)
        rss_before = proc_status(pid, "VmRSS")
        cpu_before = cpu_secs(pid)
        start = time.perf_counter()
        for sid in ids:
            run_in(rpc, sid, f"head -c {RAW_BYTES} /dev/zero | base64; echo FLO''OD_END")
        pending = set(ids)
        latencies = {"status": [], "screen_idle": [], "screen_busy": []}
        requests = {
            "status": lambda: probe.call("daemon_status"),
            "screen_idle": lambda: probe.call(
                "session_read_screen", id=idle, mode="plain"
            ),
            "screen_busy": lambda: probe.call(
                "session_read_screen", id=ids[0], mode="styled"
            ),
        }
        while pending:
            assert time.perf_counter() - start < 90, "flood did not finish in 90 s"
            for name, request in requests.items():
                begin = time.perf_counter()
                request()
                latencies[name].append(time.perf_counter() - begin)
            pending = {s for s in pending if "FLOOD_END" not in screen_text(rpc, s)}
            time.sleep(0.005)
        elapsed = time.perf_counter() - start
        cpu = cpu_secs(pid) - cpu_before
        peak = proc_status(pid, "VmHWM")

    tag = f"flood{sessions}"
    rate = sessions * ON_WIRE / elapsed / 1e6
    record(f"{tag}.throughput", rate, "MB/s")
    record(f"{tag}.daemon_cpu", cpu, "cpu_s", mb=sessions * ON_WIRE // 1_000_000)
    record(f"{tag}.peak_rss_growth", (peak - rss_before) / 1024, "MiB")
    worst = {}
    for name, samples in latencies.items():
        worst[name] = record.latency(f"{tag}.{name}_latency", samples)
    # Quiet release: tens of MB/s per session. 2 MB/s means output is being
    # processed a few bytes at a time.
    assert rate > 2.0 / record.scale
    # 10 MB of scrollback per session plus queues bounded to 2 MB each.
    assert (peak - rss_before) / 1024 < sessions * 150
    for name, got in worst.items():
        # Head-of-line blocking: quiet p95 is well under 5 ms.
        assert got["p95"] < record.budget(100), (name, got)


def test_one_session_flood(box, record):
    _flood(box, record, 1)


def test_four_session_flood(box, record):
    _flood(box, record, 4)


def test_interrupt_during_endless_output(box, record):
    """Ctrl-C must take effect promptly while a session is flooding."""
    box.start()
    with box.rpc(timeout=60) as rpc:
        sid = box.new_session(rpc)
        samples = []
        for round_no in range(5):
            # Bounded, so a lost interrupt cannot run forever.
            run_in(rpc, sid, "yes | head -c 400000000")
            wait_for(
                lambda: screen_text(rpc, sid).count("\ny\n") > 3, what="flood output"
            )
            time.sleep(0.3)
            start = time.perf_counter()
            rpc.call("session_write", id=sid, data="\x03")
            run_in(rpc, sid, f"clear; echo BA''CK{round_no}")
            wait_for(
                lambda: f"BACK{round_no}" in screen_text(rpc, sid),
                30,
                what="prompt after Ctrl-C",
            )
            samples.append(time.perf_counter() - start)
    got = record.latency("flood.interrupt_to_prompt", samples)
    # At most 256 chunks of 8 KiB sit ahead of the keystroke: well under a second.
    assert got["p50"] < record.budget(1500)
