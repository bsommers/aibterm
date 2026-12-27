"""Crashes, stalls and damaged state files."""

from __future__ import annotations

import json
import signal
import subprocess
import threading
import time

import pytest

from conftest import wait_for


def assert_state_parses(box):
    for path in box.home.rglob("*.json"):
        json.loads(path.read_bytes())


def session_ids(box):
    return {s["id"] for s in box.json("session", "list")["sessions"]}


def drain(rpc, agent):
    """Lease every deliverable message and return the ids."""
    seen = []
    while True:
        got = rpc.call("mailbox_recv", agent=agent, wait_ms=0, lease_ms=600_000)
        if got["ok"] != "mail":
            return seen
        seen.append(got["id"])


@pytest.mark.parametrize("delay", [0.05, 0.4])
def test_kill9_under_load_loses_nothing_acknowledged(sandbox, delay):
    sandbox.start()
    with sandbox.rpc() as rpc:
        sessions = {sandbox.new_session(rpc) for _ in range(5)}
    sent, acked, ambiguous, checkpoints = set(), set(), set(), set()
    started, receiving = threading.Event(), threading.Event()

    def mailer():
        message = {"subject": "s", "body": "x" * 2000}
        try:
            with sandbox.rpc() as rpc:
                for n in range(100_000):
                    sent.add(rpc.call("mailbox_send", to="m", msg=message)["id"])
                    if n % 3 == 2:
                        receiving.set()  # the crash can swallow this reply
                        got = rpc.call(
                            "mailbox_recv", agent="m", wait_ms=0, lease_ms=600_000
                        )
                        ambiguous.add(got["id"])
                        receiving.clear()
                        reply = rpc.call(
                            "mailbox_ack",
                            id=got["id"],
                            lease_token=got["lease_token"],
                        )
                        assert reply["ok"] != "error", reply
                        ambiguous.discard(got["id"])
                        acked.add(got["id"])
                    if n > 20:
                        started.set()
        except (OSError, ConnectionError, json.JSONDecodeError):
            pass  # the daemon was killed under us

    def checkpointer():
        try:
            with sandbox.rpc() as rpc:
                for sid in list(sessions) * 1000:
                    reply = rpc.call(
                        "checkpoint_create",
                        session_id=sid,
                        label="c",
                        agent_meta={"harness": None, "label": None, "notes": None},
                    )
                    checkpoints.add(reply["id"])
        except (OSError, ConnectionError, json.JSONDecodeError):
            pass

    threads = [threading.Thread(target=t) for t in (mailer, checkpointer)]
    for thread in threads:
        thread.start()
    assert started.wait(30), "no traffic before the crash"
    time.sleep(delay)  # vary where in the traffic the crash lands
    sandbox.kill(signal.SIGKILL)
    for thread in threads:
        thread.join(timeout=30)
        assert not thread.is_alive()
    assert_state_parses(sandbox)

    sandbox.start()
    assert session_ids(sandbox) == sessions
    listed = sandbox.json("checkpoint", "list")["checkpoints"]
    assert checkpoints <= {c["id"] for c in listed}
    with sandbox.rpc() as rpc:
        pending = drain(rpc, "m")
    assert len(pending) == len(set(pending)), "duplicate delivery"
    assert not acked & set(pending), "an acknowledged message came back"
    # A lease held when the daemon died stays held, so two messages can be
    # absent from the drain: the one in `ambiguous` (killed between recv and
    # ack) and one leased by a recv whose reply the crash swallowed. The second
    # must still be in the store.
    held = sent - acked - ambiguous - set(pending)
    assert len(held) <= receiving.is_set(), f"pending messages were lost: {held}"
    for mail_id in held:
        stored = sandbox.home / "mail" / f"{mail_id}.json"
        assert stored.is_file(), f"pending message {mail_id} was lost"


def test_lease_survives_crash_and_is_redelivered(sandbox):
    sandbox.start()
    sandbox.cli("mail", "send", "a", "--subject", "s", "--body", "b", check=True)
    first = sandbox.json("mail", "recv", "a", "--lease-ms", "3000")
    sandbox.kill(signal.SIGKILL)
    sandbox.start()
    early = sandbox.json("mail", "recv", "a", "--wait-ms", "0")
    assert early["ok"] == "mail_empty", "the lease must survive the crash"
    again = sandbox.json(
        "mail", "recv", "a", "--wait-ms", "10000", "--lease-ms", "3000"
    )
    assert again["id"] == first["id"] and again["delivery_count"] == 2


def test_kill9_leaves_no_shells_and_a_stale_socket_is_reused(sandbox):
    sandbox.start()
    sandbox.cli("session", "create", check=True)
    sandbox.kill(signal.SIGKILL)
    assert sandbox.sock.exists() and (sandbox.root / "s.lock").exists()
    wait_for(lambda: not sandbox.pids(), what="shells to die with their terminals")
    sandbox.start()
    assert len(session_ids(sandbox)) == 1


def test_regular_file_at_the_socket_path_and_second_daemon(sandbox):
    sandbox.sock.write_text("junk")
    sandbox.start()
    second = subprocess.run(
        [sandbox.binary("aibtermd")],
        env=sandbox.env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert second.returncode != 0 and "another aibtermd" in second.stderr
    sandbox.cli("status", check=True)


@pytest.mark.parametrize(
    "damage",
    [b"", b"{", b"\x00" * 64, b"[]", b'{"schema_version": 99}', None],
    ids=["empty", "truncated", "nul", "array", "future", "half"],
)
def test_daemon_starts_with_damaged_state_files(sandbox, damage):
    sandbox.start()
    sid = sandbox.json("session", "create")["id"]
    sandbox.cli("layout", "save", "l", check=True)
    cp = sandbox.json("checkpoint", "create", sid, "--label", "l")["id"]
    sandbox.cli("mail", "send", "a", "--subject", "s", "--body", "b", check=True)
    sandbox.kill(signal.SIGTERM)
    damaged = [p for p in sandbox.home.rglob("*.json") if p.is_file()]
    assert len(damaged) >= 4
    for path in damaged:
        data = path.read_bytes()
        path.write_bytes(data[: len(data) // 2] if damage is None else damage)

    sandbox.start()
    assert session_ids(sandbox) == set()
    assert sandbox.json("checkpoint", "list")["checkpoints"] == []
    assert sandbox.json("mail", "recv", "a", "--wait-ms", "0")["ok"] == "mail_empty"
    assert sandbox.cli("layout", "load", "l", check=False).stderr
    assert sandbox.cli("checkpoint", "restore", cp, check=False).stderr
    assert sandbox.json("session", "create")["alive"]


def test_damaged_journal_is_preserved_for_recovery(sandbox):
    sandbox.start()
    sandbox.cli("session", "create", check=True)
    sandbox.kill(signal.SIGTERM)
    journal = sandbox.home / "sessions.json"
    # One stray byte: everything is still recoverable by hand.
    damaged = journal.read_bytes() + b"}"
    journal.write_bytes(damaged)
    sandbox.start()
    sandbox.cli("session", "create", check=True)
    survivors = [p for p in sandbox.home.iterdir() if p.is_file()]
    assert any(p.read_bytes() == damaged for p in survivors)


def test_stalled_daemon_resumes_and_answers_waiting_clients(sandbox):
    sandbox.start()
    sandbox.cli("session", "create", check=True)
    sandbox.stall()
    results = []
    threads = [
        threading.Thread(target=lambda a=a: results.append(sandbox.cli(*a)))
        for a in (["status"], ["session", "list"], ["health"])
    ]
    try:
        for thread in threads:
            thread.start()
        time.sleep(2)  # hold the stall long enough for every client to be waiting
    finally:
        sandbox.resume()
    for thread in threads:
        thread.join(timeout=30)
    assert [r.returncode for r in results] == [0, 0, 0], [r.stderr for r in results]


def test_client_gives_up_on_a_stalled_daemon(sandbox):
    sandbox.start()
    sandbox.stall()
    try:
        # The client's own I/O timeout is 30s.
        done = sandbox.cli("status", check=False, timeout=60)
    finally:
        sandbox.resume()
    assert "timed out" in done.stderr
