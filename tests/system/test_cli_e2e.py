"""Documented `aibterm` CLI workflows, run as a user would type them."""

from __future__ import annotations

import json
import os
import shutil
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


def test_daemon_start_names_a_bad_session_limit(sandbox):
    done = sandbox.cli("daemon", "start", env={"AIBTERM_MAX_SESSIONS": "0"}, check=False)
    assert done.returncode != 0
    assert "AIBTERM_MAX_SESSIONS must be a positive integer" in done.stderr


def test_daemon_restart_with_a_bad_session_limit_keeps_the_daemon(daemon):
    sid = daemon.json("session", "create")["id"]
    bad = {"AIBTERM_MAX_SESSIONS": "abc"}
    done = daemon.cli("daemon", "restart", "-y", env=bad, check=False)
    assert done.returncode != 0
    assert "AIBTERM_MAX_SESSIONS must be a positive integer" in done.stderr
    assert [s["id"] for s in daemon.json("session", "list")["sessions"]] == [sid]


def test_help_and_guide_need_no_daemon(sandbox):
    assert "mail recv" in sandbox.cli("help", check=True).stdout
    assert "daemon start" in sandbox.cli("guide", check=True).stdout
    sandbox.cli("--help", check=True)
    sandbox.cli("no-such-command", check=False)


def test_help_does_not_print_a_token_from_the_environment(sandbox):
    secret = "very-secret-value"
    for flag in ("--help", "-h"):
        done = sandbox.cli(flag, env={"AIBTERM_TOKEN": secret}, check=True)
        assert secret not in done.stdout + done.stderr, flag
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
        ("harness", "spawn", "devin"),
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
    assert kinds["shell"]["available"] and kinds["devin"]["spawnable"] is False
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


@pytest.mark.parametrize("name", ["cursor_agent", "open_code"])
def test_listed_harness_kind_names_can_be_spawned(daemon, name):
    # The stubs on the private PATH stand in for the real agent CLIs.
    daemon.cli("harness", "spawn", name, check=True)


def test_daemon_start_honours_the_socket_flag(sandbox):
    other = str(sandbox.root / "other.sock")
    try:
        sandbox.cli("--socket", other, "daemon", "start", check=True)
        sandbox.cli("--socket", other, "daemon", "status", check=True)
    finally:
        sandbox.cli("--socket", other, "daemon", "stop", "--yes")


def test_tui_launcher_forwards_connection_flags(sandbox):
    # A copy, not a symlink: the CLI looks for its sibling next to itself.
    launcher = sandbox.root / "launcher"
    launcher.mkdir()
    shutil.copy2(sandbox.binary("aibterm"), launcher / "aibterm")
    stub = launcher / "aibterm-tui"
    stub.write_text('#!/bin/sh\necho "$@ $AIBTERM_TCP $AIBTERM_TOKEN" > seen.txt\n')
    stub.chmod(0o755)
    sandbox.bin_dir = launcher
    sandbox.cli("--tcp", "127.0.0.1:9", "--token", "tok-123", "tui", check=True)
    seen = (sandbox.work / "seen.txt").read_text()
    assert "127.0.0.1:9" in seen and "tok-123" in seen


def test_daemon_start_passes_the_token_flag_to_the_daemon(sandbox):
    flags = ("--token", "tok-start")
    try:
        sandbox.cli(*flags, "daemon", "start", "--listen", "127.0.0.1:0", check=True)
        sandbox.cli(*flags, "daemon", "status", check=True)
    finally:
        sandbox.cli(*flags, "daemon", "stop", "--yes")


def test_swarm_with_an_unusable_agent_starts_nothing(daemon):
    spec = daemon.work / "swarm.toml"
    for fault in (
        'harness = "devin"',
        'harness = "./no-such-program"',
        'cwd = "/no/such/directory"',
        "cols = 5000",
    ):
        spec.write_text(f'[[agents]]\nid = "a"\n[[agents]]\nid = "b"\n{fault}\n')
        result = daemon.cli("swarm", "launch", str(spec))
        assert result.returncode != 0 and "`b`" in result.stderr, (fault, result.stderr)
        started = daemon.json("session", "list")["sessions"]
        assert started == [], (fault, result.stderr)


def test_swarm_agent_with_an_empty_cwd_is_started(daemon):
    spec = daemon.work / "swarm.toml"
    spec.write_text('[[agents]]\nid = "a"\ncwd = ""\n')
    daemon.cli("swarm", "launch", str(spec), check=True)
    (session,) = daemon.json("session", "list")["sessions"]
    assert session["agent_meta"]["agent_id"] == "a"


def test_swarm_partial_failure_names_what_started(daemon):
    # The second program passes the check before the launch and is gone when its turn
    # comes: the first agent removes it during the pause between the two.
    tool = daemon.work / "tool"
    tool.write_text("#!/bin/sh\nexec sleep 300\n")
    tool.chmod(0o755)
    spec = daemon.work / "swarm.toml"
    spec.write_text(
        "[swarm]\nstagger_ms = 3000\n"
        '[[agents]]\nid = "first"\nharness = "/bin/sh"\n'
        f"args = [\"-c\", \"rm -f '{tool}'; exec sleep 300\"]\n"
        f'[[agents]]\nid = "broken"\nharness = "{tool}"\n'
        '[[agents]]\nid = "last"\n'
    )
    result = daemon.cli("swarm", "launch", str(spec), timeout=60.0)
    assert result.returncode != 0
    (running,) = daemon.json("session", "list")["sessions"]
    assert running["agent_meta"]["agent_id"] == "first"
    assert f"first (session {running['id']})" in result.stderr, result.stderr
    assert "not started: broken, last" in result.stderr, result.stderr

