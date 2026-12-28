"""Bounded load: many sessions, floods, connection storms, deep mailboxes."""

from __future__ import annotations

import os
import socket
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from conftest import Rpc, wait_for


def usage(pid):
    """(resident MiB, open fds, threads) of a process."""
    status = dict(
        line.split(":", 1) for line in open(f"/proc/{pid}/status").read().splitlines()
    )
    return (
        int(status["VmRSS"].split()[0]) // 1024,
        len(os.listdir(f"/proc/{pid}/fd")),
        int(status["Threads"]),
    )


def report(name, started, before, after, peak=None):
    print(
        f"\n{name}: {time.monotonic() - started:.1f}s "
        f"rss/fds/threads before={before} peak={peak} after={after}"
    )


def assert_released(box, before, slack_mib):
    """fds and threads go back to baseline; memory stays within `slack_mib`."""

    def settled():
        now = usage(box.proc.pid)
        return now[1] <= before[1] + 3 and now[2] <= before[2] + 5 and now

    wait_for(settled, 20, what=f"release to {before}, now {usage(box.proc.pid)}")
    after = usage(box.proc.pid)
    assert after[0] <= before[0] + slack_mib, (before, after)
    return after


def kill_all(rpc, ids):
    for sid in ids:
        assert rpc.call("session_kill", id=sid)["ok"] != "error"


def test_a_hundred_sessions_and_churn(daemon):
    pid = daemon.proc.pid
    started = time.monotonic()
    with daemon.rpc(timeout=60) as rpc:
        kill_all(rpc, [daemon.new_session(rpc)])
        before = usage(pid)
        ids = [daemon.new_session(rpc) for _ in range(100)]
        assert len(rpc.call("session_list")["sessions"]) == 100
        peak = usage(pid)
        for sid in ids:
            rpc.call("session_write", id=sid, data="echo up-$((1+1))\n")
        for sid in ids:
            wait_for(
                lambda: "up-2" in rpc.call("session_read_screen", id=sid, mode="plain")[
                    "text"
                ],
                what=f"session {sid}",
            )
        kill_all(rpc, ids)
        for _ in range(150):
            kill_all(rpc, [daemon.new_session(rpc)])
        assert rpc.call("session_list")["sessions"] == []
    after = assert_released(daemon, before, slack_mib=200)
    report("sessions", started, before, after, peak)
    wait_for(lambda: daemon.pids() == [pid], what="every shell to be reaped")


def test_reads_stay_responsive_while_a_session_floods(daemon):
    pid = daemon.proc.pid
    started = time.monotonic()
    with daemon.rpc() as rpc:
        quiet = daemon.new_session(rpc)
        before = usage(pid)
        noisy = daemon.new_session(rpc)
        rpc.call(
            "session_write",
            id=noisy,
            data="yes | head -c 50000000; echo flood-$((2+2))\n",
        )
        worst, peak, done = 0.0, before[0], False
        deadline = time.monotonic() + 60
        while not done:
            assert time.monotonic() < deadline, "flood never finished"
            tick = time.monotonic()
            assert rpc.call("session_read_screen", id=quiet, mode="plain")["ok"]
            text = rpc.call("session_read_screen", id=noisy, mode="plain")["text"]
            worst = max(worst, time.monotonic() - tick)
            done = "flood-4" in text
            peak = max(peak, usage(pid)[0])
            time.sleep(0.05)
        kill_all(rpc, [noisy])
    after = assert_released(daemon, before, slack_mib=200)
    report("flood", started, before, after, peak)
    print(f"worst read latency {worst:.3f}s")
    assert worst < 2.0, f"reads stalled for {worst:.1f}s"


def test_connection_storm_is_shed_not_fatal(daemon):
    pid = daemon.proc.pid
    started = time.monotonic()
    before = usage(pid)

    def one(_):
        with daemon.rpc(timeout=30) as rpc:
            return rpc.call("daemon_status")["ok"]

    with ThreadPoolExecutor(max_workers=64) as pool:
        assert set(pool.map(one, range(1000))) <= {"daemon_status", "busy"}

    # 200 idle connections plus 100 more than the 256 limit.
    idle = [Rpc(unix=daemon.sock) for _ in range(300)]
    try:
        for rpc in idle[:200]:
            assert rpc.call("daemon_status")["ok"] == "daemon_status"
        shed = idle[-1].recv()
        assert shed["ok"] == "busy" and shed["retry_ms"] >= 500
        peak = usage(pid)
    finally:
        for rpc in idle:
            rpc.close()
    # Abandoned connects, half-written requests and rude hang-ups.
    for n in range(200):
        raw = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        raw.connect(str(daemon.sock))
        if n % 2:
            raw.sendall(b'{"v":1,"id":1,')
        raw.close()
    after = assert_released(daemon, before, slack_mib=150)
    report("storm", started, before, after, peak)
    daemon.cli("status", check=True)


def test_thousands_of_mailbox_messages(daemon):
    pid = daemon.proc.pid
    started = time.monotonic()
    before = usage(pid)
    errors = []

    def produce(worker):
        with daemon.rpc(timeout=60) as rpc:
            for n in range(500):
                message = {"subject": f"{worker}-{n}", "body": "x" * 1000}
                got = rpc.call("mailbox_send", to="q", msg=message)
                # A queue holds 1000 messages; wait for the consumers.
                while "queue is full" in got.get("message", ""):
                    time.sleep(0.01)
                    got = rpc.call("mailbox_send", to="q", msg=message)
                if got["ok"] != "mail":
                    errors.append((worker, n))

    received = []

    def consume():
        with daemon.rpc(timeout=60) as rpc:
            while True:
                got = rpc.call("mailbox_recv", agent="q", wait_ms=2000, lease_ms=60000)
                if got["ok"] != "mail":
                    return
                ack = rpc.call(
                    "mailbox_ack", id=got["id"], lease_token=got["lease_token"]
                )
                assert ack["ok"] != "error", ack
                received.append(got["subject"])

    threads = [threading.Thread(target=produce, args=(w,)) for w in range(6)]
    threads += [threading.Thread(target=consume) for _ in range(4)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=80)
        assert not thread.is_alive()
    assert not errors
    assert len(received) == 3000 and len(set(received)) == 3000
    assert not list((daemon.home / "mail").glob("*.json"))
    after = assert_released(daemon, before, slack_mib=200)
    report("mail", started, before, after)
