"""File modes, token auth, scopes, hostile names and secret handling."""

from __future__ import annotations

import json
import os
import socket
import stat
import subprocess
import uuid


from conftest import Rpc, wait_for

NIL = str(uuid.UUID(int=0))


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def mode(path) -> int:
    return stat.S_IMODE(os.lstat(path).st_mode)


def use_everything(box):
    """Make the daemon write one of each kind of state file."""
    sid = box.json("session", "create")["id"]
    box.cli("layout", "save", "one", check=True)
    box.cli("checkpoint", "create", sid, "--label", "l", check=True)
    for extra in (["--max-deliveries", "1"], []):
        box.cli(
            "mail", "send", "a", "--subject", "s", "--body", "b", *extra, check=True
        )
    leased = box.json("mail", "recv", "a", "--lease-ms", "60000")
    box.cli("mail", "nack", leased["id"], "--token", leased["lease_token"], check=True)
    return sid


def start_tcp(box, *args):
    port = free_port()
    box.start("--listen", f"127.0.0.1:{port}", *args)

    def listening():
        try:
            socket.create_connection(("127.0.0.1", port), timeout=1).close()
            return True
        except OSError:
            return False

    wait_for(listening, what="tcp listener")
    return port


def test_state_is_private(sandbox):
    old = os.umask(0o022)
    try:
        sandbox.start()
        use_everything(sandbox)
    finally:
        os.umask(old)
    assert mode(sandbox.home) == 0o700
    assert mode(sandbox.sock) == 0o600
    checked = set()
    for root, dirs, files in os.walk(sandbox.home):
        for name in dirs:
            assert mode(os.path.join(root, name)) == 0o700, name
        for name in files:
            assert mode(os.path.join(root, name)) == 0o600, name
            checked.add(name.rsplit(".", 1)[-1])
    assert {"json", "log"} <= checked


def test_tcp_requires_the_right_token(sandbox):
    port = start_tcp(sandbox)
    token_file = sandbox.home / "auth.token"
    assert mode(token_file) == 0o600
    token = token_file.read_text().strip()
    address = ("127.0.0.1", port)
    for bad in (None, "", "wrong", token[:-1], token + "x"):
        with Rpc(tcp=address, token=bad) as rpc:
            assert rpc.call("session_list")["ok"] == "error", bad
            assert rpc.call("daemon_shutdown")["ok"] == "error", bad
    tcp = ("--tcp", f"127.0.0.1:{port}")
    assert "auth" in sandbox.cli(*tcp, "status", check=False).stderr
    assert sandbox.json(*tcp, "--token", token, "status")["pid"] == sandbox.proc.pid
    # A token on the TCP listener also protects the Unix socket; the local
    # client presents the one in the token file.
    with sandbox.rpc() as anonymous:
        assert anonymous.call("session_list")["ok"] == "error"
    assert sandbox.json("status")["pid"] == sandbox.proc.pid
    assert sandbox.json("status", env={"AIBTERM_TOKEN": token})["session_count"] == 0


def test_daemon_start_with_listen_reports_success(sandbox):
    listen = f"127.0.0.1:{free_port()}"
    sandbox.cli("daemon", "start", "--listen", listen, check=True)


def test_status_does_not_deny_a_running_daemon(sandbox):
    start_tcp(sandbox)
    done = sandbox.cli("daemon", "stop", "-y")
    assert "was not running" not in done.stdout


def test_a_refused_client_is_not_told_the_daemon_is_absent(sandbox):
    start_tcp(sandbox)
    wrong = {"AIBTERM_TOKEN": "wrong"}
    for args in (("status",), ("daemon", "status"), ("daemon", "stop", "-y")):
        done = sandbox.cli(*args, env=wrong, check=False)
        output = done.stdout + done.stderr
        assert "auth" in output and "not running" not in output, (args, output)
    done = sandbox.cli("daemon", "start", env=wrong, check=False)
    assert "is running" in done.stderr, done.stderr
    assert sandbox.proc.poll() is None


def test_the_token_file_is_never_sent_over_tcp(sandbox):
    port = start_tcp(sandbox)
    token = (sandbox.home / "auth.token").read_text()
    assert token and os.access(sandbox.home / "auth.token", os.R_OK)
    for args in (("status",), ("daemon", "status"), ("daemon", "stop", "-y")):
        done = sandbox.cli("--tcp", f"127.0.0.1:{port}", *args, check=False)
        assert "auth" in done.stdout + done.stderr, (args, done.stderr)
    assert sandbox.proc.poll() is None

    # What actually goes over the wire, as seen by a listener of our own.
    with socket.socket() as fake:
        fake.bind(("127.0.0.1", 0))
        fake.listen()
        fake.settimeout(20)
        cli = subprocess.Popen(
            [sandbox.binary("aibterm"), "--tcp", "127.0.0.1:%d" % fake.getsockname()[1], "status"],
            env=sandbox.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            peer, _ = fake.accept()
            with peer, peer.makefile("rb") as reader:
                peer.settimeout(20)
                line = reader.readline()
        finally:
            cli.kill()
            cli.wait()
    assert json.loads(line)["auth"] is None
    assert token.strip().encode() not in line


def test_scoped_tokens_limit_commands(sandbox):
    sandbox.start(
        "--scoped-token", "admin:adm",
        "--scoped-token", "agent:agt",
        "--scoped-token", "readonly:ro",
    )  # fmt: skip
    create = {"cwd": str(sandbox.work), "cols": 80, "rows": 24, "shell": None}
    with sandbox.rpc(token="adm") as admin:
        sid = sandbox.new_session(admin)
    with sandbox.rpc(token="ro") as ro:
        assert ro.call("session_list")["ok"] == "session_list"
        for cmd, fields in (
            ("session_create", create),
            ("session_write", {"id": sid, "data": "x"}),
            ("session_kill", {"id": sid}),
            ("layout_save", {"name": "x"}),
            ("checkpoint_gc", {"max_per_session": 0}),
            ("daemon_shutdown", {}),
        ):
            reply = ro.call(cmd, **fields)
            assert reply["ok"] == "error" and "scope" in reply["message"], cmd
    with sandbox.rpc(token="agt") as agent:
        assert agent.call("session_write", id=sid, data="x")["ok"] == "empty"
        for cmd, fields in (
            ("session_kill", {"id": sid}),
            ("checkpoint_restore", {"checkpoint_id": NIL}),
            ("harness_spawn", {"kind": "shell", "opts": {"args": [], "env": []}}),
            ("daemon_shutdown", {}),
        ):
            reply = agent.call(cmd, **fields)
            assert reply["ok"] == "error" and "scope" in reply["message"], cmd
    with sandbox.rpc() as anonymous:
        assert anonymous.call("session_list")["ok"] == "error"


TRAVERSAL = ["../escape", "/tmp/escape", "a/b", "..", ".hidden", "x" * 65, ""]


def test_traversal_names_are_rejected_by_cli_and_mcp(daemon, mcp_factory):
    mcp = mcp_factory()
    mcp.initialize()
    daemon.cli("session", "create", check=True)
    for name in TRAVERSAL:
        for op in ("save", "load"):
            done = daemon.cli("layout", op, name, check=False)
            assert "invalid layout name" in done.stderr, (op, name, done.stderr)
            failed, text = mcp.tool(f"layout_{op}", {"name": name})
            assert failed and "invalid layout name" in text, (op, name, text)
    for name in ("../../escape", NIL + "/../x"):
        daemon.cli("mail", "ack", name, check=False)
        daemon.cli("checkpoint", "restore", name, check=False)
        assert mcp.tool("mailbox_ack", {"id": name})[0]
    # A hostile recipient name is only data: it must never become a path.
    daemon.cli("mail", "send", "../../escape", "--subject", "s", "--body", "b")
    assert not list(daemon.root.rglob("escape*"))


def test_session_identity_markers_are_not_inherited(sandbox):
    markers = {"CLAUDECODE": "leak1", "TMUX": "leak2", "CLAUDE_CODE_SESSION_ID": "leak3"}
    sandbox.start(env={**markers, "QA_PLAIN": "inherited"})
    sid = sandbox.json("session", "create")["id"]
    sandbox.cli("session", "write", sid, r"env > env.txt; echo do''ne\n", check=True)
    wait_for(
        lambda: "done" in sandbox.cli("session", "screen", sid).stdout, what="env dump"
    )
    dumped = (sandbox.work / "env.txt").read_text()
    assert "QA_PLAIN=inherited" in dumped  # ordinary variables are passed through
    assert "leak" not in dumped


def test_secrets_are_not_persisted(sandbox):
    sandbox.start(env={"QA_API_KEY": "s3cr3t-daemon-env"})
    spec = sandbox.work / "s.toml"
    spec.write_text(
        '[swarm]\nstagger_ms = 0\n[[agents]]\nid = "a"\n'
        'env = ["OPENAI_API_KEY=s3cr3t-spec-env"]\n'
    )
    sid = sandbox.json("swarm", "launch", str(spec))["sessions"][0]["id"]
    sandbox.cli("checkpoint", "create", sid, "--label", "l", check=True)
    sandbox.cli("daemon", "stop", "-y", check=True)
    persisted = [p for p in sandbox.home.rglob("*") if p.is_file()]
    assert any(p.name == "sessions.json" for p in persisted)
    for path in persisted:
        assert b"s3cr3t" not in path.read_bytes(), path.name


def test_oversized_and_garbage_requests_do_not_hurt_the_daemon(daemon):
    with daemon.rpc() as rpc:
        rpc.send_raw(b"not json\n")
        assert rpc.recv()["ok"] == "error"
        assert rpc.call("no_such_command")["ok"] == "error"
        try:
            rpc.send_raw(b"x" * (2 * 1024 * 1024))
            assert rpc.recv()["ok"] == "error"
        except ConnectionError:
            pass  # the daemon hung up on us, which is the point
    with daemon.rpc() as rpc:
        rpc.send_raw(b"[" * 100_000 + b"\n")
        assert rpc.recv()["ok"] == "error"
        assert rpc.call("daemon_status")["ok"] == "daemon_status"
