"""Mailbox throughput, wake-up delay, and cost against queue depth."""

from __future__ import annotations

import json
import statistics
import threading
import time
import uuid

import pytest

from conftest import spawn_until_ready, timed

DEPTHS = (10, 100, 1000, 5000)


def _send(rpc, to: str, **extra) -> None:
    msg = {"subject": "s", "body": "b" * 200, **extra}
    result = rpc.call("mailbox_send", to=to, msg=msg)
    assert result["ok"] == "mail", result


def _recv_ack(rpc, agent: str, wait_ms: int = 0) -> None:
    got = rpc.call("mailbox_recv", agent=agent, wait_ms=wait_ms, lease_ms=60_000)
    assert got["ok"] == "mail", got
    done = rpc.call("mailbox_ack", id=got["id"], lease_token=got["lease_token"])
    assert done["ok"] != "error", done


def _prefill(box, agent: str, count: int, **extra) -> None:
    """Write queued envelopes directly: 5000 sends would be 5000 fsyncs."""
    mail = box.data / "mail"
    mail.mkdir(mode=0o700, exist_ok=True)
    for i in range(count):
        ident = str(uuid.uuid4())
        env = {
            "id": ident,
            "to": agent,
            "from": None,
            "subject": "s",
            "body": "b" * 200,
            "created_at": f"{time.strftime('%Y-%m-%d', time.gmtime())}T00:00:00.{i:06d}+00:00",
            "delivery_count": 0,
            "max_deliveries": 3,
            **extra,
        }
        (mail / f"{ident}.json").write_text(json.dumps(env))


def test_throughput(box, record):
    box.start()
    with box.rpc() as rpc:
        count = 200
        start = time.perf_counter()
        for _ in range(count):
            _send(rpc, "worker")
        send_rate = count / (time.perf_counter() - start)
        record("mail.send_rate_1conn", send_rate, "msg/s")
        start = time.perf_counter()
        for _ in range(count):
            _recv_ack(rpc, "worker")
        ack_rate = count / (time.perf_counter() - start)
        record("mail.recv_ack_rate_1conn", ack_rate, "msg/s")

    def sender() -> None:
        with box.rpc() as own:
            for _ in range(50):
                _send(own, "many")

    threads = [threading.Thread(target=sender) for _ in range(8)]
    start = time.perf_counter()
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(60)
    record("mail.send_rate_8conn", 400 / (time.perf_counter() - start), "msg/s")
    with box.rpc() as rpc:
        assert rpc.call("mailbox_recv", agent="many", wait_ms=0)["ok"] == "mail"
    # Each message is one or two fsyncs; 20/s means something else is wrong.
    assert send_rate > 20 / record.scale
    assert ack_rate > 10 / record.scale


def _wake_samples(box, agent: str, rounds: int) -> list[float]:
    samples = []
    with box.rpc() as receiver, box.rpc() as sender:
        for _ in range(rounds):
            done = []

            def wait() -> None:
                _recv_ack_got = receiver.call(
                    "mailbox_recv", agent=agent, wait_ms=10_000
                )
                done.append((time.perf_counter(), _recv_ack_got["ok"]))

            thread = threading.Thread(target=wait)
            thread.start()
            time.sleep(0.02)  # let the receive block
            start = time.perf_counter()
            _send(sender, agent)
            thread.join(15)
            assert done and done[0][1] == "mail", done
            samples.append(done[0][0] - start)
    return samples


def test_wakeup_delay(box, record):
    box.start()
    got = record.latency("mail.send_to_blocked_recv", _wake_samples(box, "w", 100))
    # Includes the send's fsync. Quiet release: a few ms. A poll interval
    # instead of a notification would show up as hundreds.
    assert got["p50"] < record.budget(150)


def test_wakeup_with_idle_waiters_and_backlog(box, record):
    """Wake-up delay stays bounded with many idle waiters and a deep backlog."""
    _prefill(box, "backlog", 5000)
    spawn_until_ready(box, 60)
    plain = statistics.median(_wake_samples(box, "w", 30))
    waiters = [box.rpc(timeout=40) for _ in range(100)]
    try:
        for i, rpc in enumerate(waiters):
            request = {
                "v": 1,
                "id": i,
                "auth": None,
                "cmd": {"cmd": "mailbox_recv", "agent": f"idle{i}", "wait_ms": 30000},
            }
            rpc.send_raw(json.dumps(request).encode() + b"\n")
        time.sleep(1.0)
        herd = statistics.median(_wake_samples(box, "w", 30))
    finally:
        for rpc in waiters:
            rpc.close()
    record("mail.wake_backlog5000_no_waiters", plain * 1000, "ms")
    record("mail.wake_backlog5000_100_waiters", herd * 1000, "ms")
    assert herd < record.budget(1.5)


def test_cost_against_queue_depth(box, record):
    costs = {}
    for depth in DEPTHS:
        _prefill(box, "deep", depth)
        start = time.perf_counter()
        spawn_until_ready(box, 60)
        record(f"mail.start_with_{depth}_queued", (time.perf_counter() - start) * 1000, "ms")
        with box.rpc(timeout=60) as rpc:
            empty = statistics.median(
                timed(lambda: rpc.call("mailbox_recv", agent="nobody", wait_ms=0), 200)
            )
            send = statistics.median(timed(lambda: _send(rpc, "other"), 40))
            take = statistics.median(timed(lambda: _recv_ack(rpc, "deep"), 8))
        box.kill(15)
        for path in (box.data / "mail").glob("*.json"):
            path.unlink()
        record(f"mail.empty_recv_depth{depth}", empty * 1000, "ms")
        record(f"mail.send_depth{depth}", send * 1000, "ms")
        record(f"mail.recv_ack_depth{depth}", take * 1000, "ms")
        costs[depth] = (empty, send, take)
    # Send and receive are dominated by fsync, so they should barely move.
    assert costs[5000][1] < 8 * costs[100][1] + 0.02
    assert costs[5000][2] < 8 * costs[100][2] + 0.02
    # For an empty receive, 50x the depth may cost at most 150x, and it stays
    # cheap in absolute terms.
    assert costs[5000][0] < 150 * max(costs[100][0], 0.00003)
    assert costs[5000][0] < record.budget(0.030)


def test_cost_of_ttl_and_leases_at_depth(box, record):
    """Receive and status cost with many TTL and leased messages queued."""
    far = "2030-01-01T00:00:00+00:00"
    _prefill(box, "ttl", 5000, expires_at=far)
    _prefill(box, "held", 5000, lease_token="t", lease_expires_at=far, expires_at=far)
    spawn_until_ready(box, 60)
    with box.rpc(timeout=60) as rpc:
        empty = record.latency(
            "mail.empty_recv_5000ttl_5000leased",
            timed(lambda: rpc.call("mailbox_recv", agent="nobody", wait_ms=0), 100),
        )
        status = []
        stop = threading.Event()

        def poll() -> None:
            with box.rpc(timeout=60) as own:
                while not stop.is_set():
                    own.call("mailbox_recv", agent="nobody", wait_ms=0)

        pollers = [threading.Thread(target=poll) for _ in range(4)]
        for thread in pollers:
            thread.start()
        try:
            status = timed(lambda: rpc.call("daemon_status"), 200)
        finally:
            stop.set()
            for thread in pollers:
                thread.join(30)
    got = record.latency("mail.status_while_4_pollers_backlog10000", status)
    assert empty["p50"] < record.budget(60)
    # Concurrent receives must not hold up other requests.
    assert got["p50"] < record.budget(200)
