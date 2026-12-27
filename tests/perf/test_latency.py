"""Request latency: persistent connection, CLI process per call, and MCP."""

from __future__ import annotations

from conftest import Mcp, run_in, screen_text, timed, wait_for

N = 2000


def test_persistent_connection_latency(box, record):
    box.start()
    with box.rpc() as rpc:
        sid = box.new_session(rpc)
        run_in(rpc, sid, "seq 1 200; echo FI''LLED")
        wait_for(lambda: "FILLED" in screen_text(rpc, sid), what="shell output")
        ids = [sid] + [box.new_session(rpc) for _ in range(9)]
        generation = rpc.call("session_read_screen", id=sid, mode="plain")[
            "generation"
        ]
        reads = [{"id": i, "mode": "plain"} for i in ids]
        cases = {
            # name: (request, budget for p50 in ms). Budgets are about ten
            # times the quiet release medians (0.02-0.5 ms), with a 2 ms floor
            # so scheduler noise cannot fail a microsecond-scale call.
            "hello": (lambda: rpc.call("hello", client="perf"), 2.0),
            "daemon_status": (lambda: rpc.call("daemon_status"), 2.0),
            "session_list_10": (lambda: rpc.call("session_list"), 4.0),
            "screen_plain": (
                lambda: rpc.call("session_read_screen", id=sid, mode="plain"),
                3.0,
            ),
            "screen_styled": (
                lambda: rpc.call("session_read_screen", id=sid, mode="styled"),
                6.0,
            ),
            "screen_unchanged": (
                lambda: rpc.call(
                    "session_read_screen",
                    id=sid,
                    mode="plain",
                    since_generation=generation,
                ),
                2.0,
            ),
            "screens_batched_10": (
                lambda: rpc.call("screens_read", reads=reads),
                6.0,
            ),
        }
        over = []
        for name, (call, budget) in cases.items():
            assert call()["ok"] != "error", name
            got = record.latency(f"latency.{name}", timed(call, N))
            if got["p50"] >= record.budget(budget):
                over.append((name, got["p50"], record.budget(budget)))
        assert not over, f"p50 over budget (name, ms, budget): {over}"


def test_cli_process_latency(box, record):
    box.start()
    got = record.latency(
        "latency.cli_status", timed(lambda: box.cli("status", check=True), 100)
    )
    # Quiet release median is a few ms (exec + connect); 80 ms means something
    # is retrying or sleeping.
    assert got["p50"] < record.budget(80)


def test_mcp_latency(box, record):
    box.start()
    client = Mcp(box)
    try:
        client.initialize()
        listing = record.latency(
            "latency.mcp_tools_list", timed(lambda: client.request("tools/list"), 300)
        )
        call = record.latency(
            "latency.mcp_daemon_status",
            timed(lambda: client.ok("daemon_status"), 300),
        )
    finally:
        client.close()
    # Quiet release medians are under 1 ms.
    assert listing["p50"] < record.budget(10)
    assert call["p50"] < record.budget(10)
