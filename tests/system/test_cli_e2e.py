"""Documented `aibterm` CLI workflows, run as a user would type them."""

from __future__ import annotations

import json
import os
import time
import uuid

import pytest

from conftest import wait_for

NIL = "00000000-0000-0000-0000-000000000000"


def screen(box, sid):
    return box.cli("session", "screen", sid, check=True).stdout


def test_onboarding_init_start_doctor_health_stop(sandbox):
    down = sandbox.cli("status", check=False)
    assert str(sandbox.sock) in down.stderr and down.stdout == ""
    doctor = sandbox.cli("doctor", check=False)
    assert "aibterm init" in doctor.stderr
    assert "aibterm daemon start" in doctor.stdout + doctor.stderr

    assert "Initialized" in sandbox.cli("init", check=True).stdout
    assert "Already initialized" in sandbox.cli("init", check=True).stdout
    sandbox.cli("init", "--force", check=True)

    assert "started aibtermd pid" in sandbox.cli("daemon", "start", check=True).stdout
    again = sandbox.cli("daemon", "start", check=False)
    assert "already running" in again.stderr
    assert "all checks passed" in sandbox.cli("doctor", check=True).stdout
    assert sandbox.cli("daemon", "status", check=True).stdout.startswith("running:")
    assert sandbox.json("status")["session_count"] == 0

    assert "sessions:" in sandbox.cli("health", check=True).stdout
    health = sandbox.json("health", "--json")
    assert health["healthy"] is True and health["journal_ok"] is True

    assert "stopped aibtermd" in sandbox.cli("daemon", "stop", check=True).stdout
    assert "not running" in sandbox.cli("daemon", "stop", check=True).stdout
    assert sandbox.cli("daemon", "status", check=False).stdout.strip() == "not running"
    sandbox.cli("health", check=False)


def test_help_and_guide_need_no_daemon(sandbox):
    assert "mail recv" in sandbox.cli("help", check=True).stdout
    assert "daemon start" in sandbox.cli("guide", check=True).stdout
    sandbox.cli("--help", check=True)
    sandbox.cli("no-such-command", check=False)


def test_help_does_not_print_a_token_from_the_environment(sandbox):
    secret = "very-secret-value"
    for args in (("--help",), ("status", "--help")):
        done = sandbox.cli(*args, env={"AIBTERM_TOKEN": secret}, check=True)
        assert secret not in done.stdout + done.stderr, args
    assert "AIBTERM_TOKEN" in sandbox.cli("--help", check=True).stdout


def test_session_lifecycle(daemon):
    session = daemon.json("session", "create", "--cols", "100", "--rows", "30")
    sid = session["id"]
    assert (session["cols"], session["rows"], session["alive"]) == (100, 30, True)
    daemon.cli("session", "write", sid, r"echo mark-$((40+2))\n", check=True)
    wait_for(lambda: "mark-42" in screen(daemon, sid), what="echo output")
    assert [s["id"] for s in daemon.json("session", "list")["sessions"]] == [sid]
    daemon.cli("session", "kill", sid, check=True)
    assert daemon.json("session", "list")["sessions"] == []
    gone = daemon.cli("session", "screen", sid, check=False)
    assert "not found" in gone.stderr and gone.stdout == ""


@pytest.mark.parametrize(
    "args",
    [
        ("session", "kill", NIL),
        ("session", "screen", "not-a-uuid"),
        ("session", "write", NIL, "x"),
        ("session", "create", "--shell", "/no/such/shell"),
        ("session", "create", "--cols", "70000"),
        ("layout", "load", "missing"),
        ("layout", "save", "../escape"),
        ("layout", "auto", "spiral"),
        ("checkpoint", "restore", NIL),
        ("checkpoint", "create", NIL, "--label", "x"),
        ("mail", "ack", NIL),
        ("mail", "nack", NIL),
        ("harness", "signal", NIL, "pause"),
        ("harness", "spawn", "grok"),
        ("swarm", "launch", "no-such.toml"),
    ],
    ids=lambda a: "-".join(a)[:40],
)
def test_errors_exit_nonzero_with_message_on_stderr(daemon, args):
    done = daemon.cli(*args, check=False)
    assert done.stderr.strip() and done.stdout == ""
    assert "panicked" not in done.stderr
    daemon.cli("status", check=True)


def test_layout_auto_save_load(daemon):
    ids = [daemon.json("session", "create")["id"] for _ in range(3)]
    for mode in ("tile", "stack", "grid"):
        layout = daemon.json("layout", "auto", mode)
        assert all(sid in json.dumps(layout["root"]) for sid in ids)
    daemon.cli("layout", "save", "default", check=True)
    saved = daemon.json("layout", "get")["root"]
    daemon.cli("layout", "auto", "stack", check=True)
    assert daemon.json("layout", "load", "default")["root"] == saved


def test_checkpoint_create_list_restore_gc(daemon):
    sid = daemon.json("session", "create")["id"]
    daemon.cli("session", "write", sid, r"echo before-$((6*7))\n", check=True)
    wait_for(lambda: "before-42" in screen(daemon, sid), what="echo output")
    first = daemon.json("checkpoint", "create", sid, "--label", "before-refactor")
    for n in range(3):
        daemon.cli("checkpoint", "create", sid, "--label", f"n{n}", check=True)
    listed = daemon.json("checkpoint", "list", "--session", sid)["checkpoints"]
    assert len(listed) == 4
    restored = daemon.json("checkpoint", "restore", first["id"])
    assert restored["id"] != sid
    wait_for(lambda: "before-42" in screen(daemon, restored["id"]), what="VT replay")
    assert daemon.json("checkpoint", "gc", "--keep", "2")["removed"] == 2
    assert len(daemon.json("checkpoint", "list")["checkpoints"]) == 2


def test_mail_lease_ack_nack_and_dead_letters(daemon):
    box = "session:" + str(uuid.uuid4())

    def send(subject, *extra):
        return daemon.json(
            "mail", "send", box, "--subject", subject, "--body", "hello", *extra
        )

    def recv(*extra):
        return daemon.json("mail", "recv", box, "--wait-ms", "0", *extra)

    sent = send("ping")
    leased = recv("--lease-ms", "30000")
    assert leased["id"] == sent["id"] and leased["delivery_count"] == 1
    assert recv()["ok"] == "mail_empty"
    stale = daemon.cli("mail", "ack", sent["id"], "--token", "wrong", check=False)
    assert stale.stderr
    daemon.cli("mail", "nack", sent["id"], "--token", leased["lease_token"], check=True)
    leased = recv("--lease-ms", "30000")
    assert leased["delivery_count"] == 2
    daemon.cli("mail", "ack", sent["id"], "--token", leased["lease_token"], check=True)
    assert recv()["ok"] == "mail_empty"

    capped = send("once", "--max-deliveries", "1")
    token = recv("--lease-ms", "30000")["lease_token"]
    daemon.cli("mail", "nack", capped["id"], "--token", token, check=True)
    dropped = send("drop")
    token = recv("--lease-ms", "30000")["lease_token"]
    daemon.cli(
        "mail", "nack", dropped["id"], "--token", token, "--no-requeue", check=True
    )
    dead = daemon.json("mail", "dead-letters", "--agent", box)["messages"]
    assert {m["id"] for m in dead} == {capped["id"], dropped["id"]}

    send("short-lived", "--ttl-secs", "1")
    time.sleep(1.2)  # the TTL itself is what is under test
    assert recv()["ok"] == "mail_empty"


def test_mail_lease_expiry_redelivers(daemon):
    daemon.cli("mail", "send", "w", "--subject", "s", "--body", "b", check=True)
    first = daemon.json("mail", "recv", "w", "--lease-ms", "200")
    second = daemon.json("mail", "recv", "w", "--wait-ms", "5000")
    assert second["id"] == first["id"]


def test_harness_and_agent_listing(daemon):
    kinds = {h["kind"]: h for h in daemon.json("harness", "list")["harnesses"]}
    assert kinds["shell"]["available"] and kinds["grok"]["spawnable"] is False
    sid = daemon.json("harness", "spawn", "shell", "--cwd", str(daemon.work))["id"]
    for signal_name in ("pause", "resume"):
        daemon.cli("harness", "signal", sid, signal_name, check=True)
    # A restart replaces the session: the new id is in the reply.
    sid = daemon.json("harness", "signal", sid, "restart")["id"]
    agents = daemon.json("agent", "list")["sessions"]
    assert [a["id"] for a in agents] == [sid]


def test_swarm_launch_shell_only(daemon):
    spec = daemon.work / "swarm.toml"
    spec.write_text(
        '[swarm]\nname = "qa"\nstagger_ms = 10\nlayout = "grid"\n\n'
        '[[agents]]\nid = "worker"\nharness = "shell"\ncount = 3\n'
        'group = "qa"\n'
    )
    launched = daemon.json("swarm", "launch", str(spec))["sessions"]
    assert len(launched) == 3
    listed = daemon.json("swarm", "list", "--group", "qa")["sessions"]
    assert len(listed) == 3
    assert daemon.json("agent", "list", "--group", "other")["sessions"] == []


def test_restart_keeps_sessions_and_asks_first(sandbox):
    sandbox.cli("daemon", "start", check=True)
    sid = sandbox.json("session", "create")["id"]
    refused = sandbox.cli("daemon", "restart", check=False)
    assert "--yes" in refused.stderr
    assert sandbox.cli("daemon", "stop", check=False).stderr
    assert "restarted" in sandbox.cli("daemon", "restart", "-y", check=True).stdout
    assert [s["id"] for s in sandbox.json("session", "list")["sessions"]] == [sid]
    sandbox.cli("daemon", "stop", "-y", check=True)


def test_service_print_is_side_effect_free(sandbox):
    for platform in ("systemd", "launchd"):
        unit = sandbox.cli(
            "daemon", "service", "print", "--platform", platform, check=True
        ).stdout
        assert "aibtermd" in unit
    assert not (sandbox.root / "u" / ".config").exists()


def test_new_shells_start_in_the_callers_directory_by_default(daemon):
    here = daemon.root / "caller"
    here.mkdir()
    assert daemon.json("session", "create", cwd=here)["cwd"] == str(here)


@pytest.mark.parametrize("size", [("0", "0"), ("0", "24"), ("80", "0"), ("5000", "1")])
def test_out_of_range_session_size_is_rejected(daemon, size):
    cols, rows = size
    refused = daemon.cli("session", "create", "--cols", cols, "--rows", rows, check=False)
    assert "out of range" in refused.stdout + refused.stderr
    assert daemon.json("session", "list")["sessions"] == []


def test_missing_cwd_is_rejected(daemon):
    refused = daemon.cli("session", "create", "--cwd", "/no/such/dir", check=False)
    assert refused.returncode != 0
    assert "/no/such/dir" in refused.stdout + refused.stderr
    assert daemon.json("session", "list")["sessions"] == []


@pytest.mark.parametrize(
    "args,expected",
    [
        (("harness", "spawn", "shell"), "."),
        (("harness", "spawn", "shell", "--cwd", "sub"), "sub"),
        (("session", "create", "--cwd", "sub"), "sub"),
    ],
    ids=["harness", "harness-relative", "session-relative"],
)
def test_directories_resolve_against_the_caller(daemon, args, expected):
    here = daemon.root / "caller"
    (here / "sub").mkdir(parents=True)
    sid = daemon.json(*args, cwd=here)["id"]
    out = daemon.root / "pwd.txt"
    daemon.cli("session", "write", sid, f"pwd > {out}.tmp; mv {out}.tmp {out}\\n")
    wait_for(out.exists, what="pwd output")
    assert out.read_text().strip() == os.path.normpath(here / expected)


def test_swarm_directories_resolve_against_the_caller(daemon):
    here = daemon.root / "caller"
    (here / "sub").mkdir(parents=True)
    spec = here / "swarm.toml"
    spec.write_text(
        '[[agents]]\nid = "a"\nharness = "shell"\ncwd = "sub"\n'
        '[[agents]]\nid = "b"\nharness = "shell"\n'
    )
    launched = daemon.json("swarm", "launch", str(spec), cwd=here)["sessions"]
    assert [s["cwd"] for s in launched] == [str(here / "sub"), str(here)]
