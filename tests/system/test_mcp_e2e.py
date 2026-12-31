"""`aibterm-mcp` over stdio: handshake, every tool, and hostile input."""

from __future__ import annotations

import uuid

import pytest

from conftest import wait_for

NIL = str(uuid.UUID(int=0))

TOOLS = {
    "daemon_status", "daemon_health", "help",
    "session_create", "session_list", "session_screen", "session_write",
    "session_kill", "layout_get", "layout_auto", "layout_save", "layout_load",
    "checkpoint_create", "checkpoint_list", "checkpoint_restore",
    "checkpoint_gc", "mailbox_send", "mailbox_recv", "mailbox_ack",
    "mailbox_nack", "mailbox_dead_letters", "mailbox_dead_letter_replay", "mailbox_dead_letter_purge",
    "agent_list", "swarm_launch",
    "harness_spawn", "harness_signal", "harness_list",
}  # fmt: skip


@pytest.fixture
def mcp(daemon, mcp_factory):
    client = mcp_factory()
    client.initialize()
    return client


def test_handshake_and_tool_catalogue(mcp_factory, sandbox):
    client = mcp_factory()
    info = client.initialize()
    assert info["serverInfo"]["name"] == "aibterm" and "tools" in info["capabilities"]
    assert client.request("ping")["result"] == {}
    tools = client.request("tools/list")["result"]["tools"]
    assert sorted(t["name"] for t in tools) == sorted(TOOLS) and len(tools) == 28
    types = {"string", "integer", "boolean", "object", "array", "number"}
    for tool in tools:
        schema = tool["inputSchema"]
        assert tool["description"] and schema["type"] == "object"
        assert all(p["type"] in types for p in schema["properties"].values())
        assert set(schema.get("required", [])) <= set(schema["properties"])
    # Neither the handshake nor the catalogue needs (or starts) a daemon.
    assert not sandbox.sock.exists()
    assert client.request("no/such/method")["error"]["code"] == -32601


def test_every_tool_with_valid_arguments(mcp, daemon):
    used = set()

    def ok(name, args=None):
        used.add(name)
        return mcp.ok(name, args)

    assert ok("daemon_status")["session_count"] == 0
    assert ok("daemon_health")["healthy"] is True
    assert "text" in ok("help")
    sid = ok("session_create", {"cwd": str(daemon.work), "cols": 90, "rows": 20})["id"]
    assert ok("session_list")["sessions"][0]["id"] == sid
    ok("session_write", {"id": sid, "data": "echo mcp-$((40+2))\n"})
    wait_for(
        lambda: "mcp-42" in ok("session_screen", {"id": sid})["text"],
        what="echo output",
    )
    ok("layout_auto", {"mode": "grid"})
    ok("layout_save", {"name": "m"})
    ok("layout_load", {"name": "m"})
    assert sid in str(ok("layout_get"))
    cp = ok("checkpoint_create", {"session_id": sid, "label": "l"})["id"]
    assert ok("checkpoint_list", {"session_id": sid})["checkpoints"][0]["id"] == cp
    restored = ok("checkpoint_restore", {"id": cp})["id"]
    assert ok("checkpoint_gc", {"max_per_session": 5})["kept"] == 1

    ok("mailbox_send", {"to": "a", "subject": "s", "body": "b", "max_deliveries": 1})
    leased = ok("mailbox_recv", {"agent": "a", "lease_ms": 30000})
    ack = {"id": leased["id"], "lease_token": leased["lease_token"]}
    ok("mailbox_nack", {**ack, "requeue": True})
    dead = ok("mailbox_dead_letters", {"agent": "a"})["messages"]
    assert [m["id"] for m in dead] == [leased["id"]]
    ok("mailbox_dead_letter_replay", {"id": leased["id"], "dry_run": True})
    assert len(ok("mailbox_dead_letters", {"agent": "a"})["messages"]) == 1
    assert ok("mailbox_dead_letter_purge", {"agent": "a"})["removed"] == 1
    ok("mailbox_send", {"to": "a", "subject": "s2", "body": "b"})
    leased = ok("mailbox_recv", {"agent": "a", "lease_ms": 30000})
    ok("mailbox_ack", {"id": leased["id"], "lease_token": leased["lease_token"]})
    assert ok("mailbox_recv", {"agent": "a", "wait_ms": 0})["ok"] == "mail_empty"

    spawned = ok("harness_spawn", {"kind": "shell", "group": "g", "role": "r"})["id"]
    ok("harness_signal", {"id": spawned, "signal": "pause"})
    ok("harness_signal", {"id": spawned, "signal": "resume"})
    assert len(ok("agent_list", {"group": "g"})["sessions"]) == 1
    toml = '[swarm]\nstagger_ms = 0\n[[agents]]\nid = "x"\ncount = 2\n'
    assert len(ok("swarm_launch", {"toml": toml})["sessions"]) == 2
    assert ok("harness_list")["harnesses"]
    for session in (sid, restored):
        ok("session_kill", {"id": session})
    assert used == TOOLS


# Arguments that must be refused.
REFUSED = [
    ("session_screen", {}),
    ("session_screen", {"id": 5}),
    ("session_screen", {"id": "junk"}),
    ("session_screen", {"id": NIL}),
    ("session_write", {"data": "x"}),
    ("session_write", {"id": NIL, "data": "x"}),
    ("session_kill", {}),
    ("session_kill", {"id": NIL}),
    ("layout_auto", {"mode": "spiral"}),
    ("layout_save", {"name": "../escape"}),
    ("layout_load", {"name": "/etc/passwd"}),
    ("layout_load", {"name": "missing"}),
    ("checkpoint_create", {}),
    ("checkpoint_create", {"session_id": NIL}),
    ("checkpoint_list", {"session_id": "junk"}),
    ("checkpoint_restore", {}),
    ("checkpoint_restore", {"id": NIL}),
    ("mailbox_ack", {}),
    ("mailbox_ack", {"id": "../../x"}),
    ("mailbox_nack", {"id": 5}),
    ("swarm_launch", {}),
    ("swarm_launch", {"toml": "[[agents]]"}),
    ("swarm_launch", {"spec": {"agents": [{"id": "a", "count": 100000}]}}),
    ("swarm_launch", {"spec": {"agents": [{"id": "a", "count": -1}]}}),
    ("harness_spawn", {"kind": "devin"}),
    ("harness_signal", {"id": NIL, "signal": "pause"}),
    ("harness_signal", {"id": NIL, "signal": "kill"}),
    ("no_such_tool", {}),
]


def test_invalid_arguments_are_tool_errors(mcp):
    for name, args in REFUSED:
        failed, text = mcp.tool(name, args)
        assert failed and text, f"{name}({args}) was accepted: {text[:200]}"
    assert mcp.ok("session_list")["sessions"] == []


# Arguments of the wrong type, outside the range of the field, or missing.
OUT_OF_SCHEMA = [
    ("session_create", {"cols": 65536}),
    ("session_create", {"cols": -1}),
    ("session_create", {"cols": 1.5}),
    ("session_create", {"cols": "100"}),
    ("mailbox_send", {"to": "a", "max_deliveries": 2**32}),
    ("mailbox_send", {"to": "a", "ttl_secs": -5}),
    ("mailbox_recv", {"wait_ms": -1}),
    ("checkpoint_gc", {"max_per_session": -1}),
    ("session_create", {"cwd": 5}),
    ("session_write", {"id": "$sid"}),  # required `data` missing
    ("session_write", {"id": "$sid", "data": 5}),
    ("layout_save", {"name": 5}),
    ("mailbox_send", {"to": 5, "body": "private"}),
    ("harness_spawn", {"kind": 5}),
    ("harness_signal", {"id": "$sid", "signal": 5}),
]


@pytest.mark.parametrize("name,args", OUT_OF_SCHEMA, ids=lambda v: str(v)[:40])
def test_schema_violations_are_rejected(mcp, name, args):
    if "$sid" in args.values():
        sid = mcp.ok("session_create")["id"]
        args = {k: sid if v == "$sid" else v for k, v in args.items()}
    failed, text = mcp.tool(name, args)
    assert failed, text[:200]


def test_mistyped_lease_does_not_destroy_the_message(mcp):
    mcp.ok("mailbox_send", {"to": "a", "subject": "keep", "body": "b"})
    mcp.tool("mailbox_recv", {"agent": "a", "lease_ms": "200"})
    assert mcp.ok("mailbox_recv", {"agent": "a", "wait_ms": 1000})["ok"] == "mail"


def test_malformed_lines_do_not_kill_the_server(mcp_factory):
    client = mcp_factory()
    client.initialize()
    client.send(b"{not json")
    assert client.recv()["error"]["code"] == -32700
    for line in (b"", b"[]", b"null", b'"text"', b"x" * 100_000):
        client.send(line)
    client.send({"jsonrpc": "2.0", "method": "notifications/cancelled"})
    client.send({"jsonrpc": "2.0", "id": "probe", "method": "ping"})
    seen = client.recv()
    while seen.get("id") != "probe":
        assert seen["error"]["code"] in (-32700, -32600), seen
        seen = client.recv()


def test_non_utf8_line_does_not_kill_the_server(mcp_factory):
    client = mcp_factory()
    client.initialize()
    client.send(b"\xff\xfe")
    client.send({"jsonrpc": "2.0", "id": 99, "method": "ping"})
    reply = client.recv(10)
    if reply.get("id") is None:
        reply = client.recv(10)
    assert reply["id"] == 99


def test_lazy_connect_starts_the_daemon_and_survives_restart(sandbox, mcp_factory):
    client = mcp_factory()
    client.initialize()
    assert not sandbox.sock.exists()
    sid = client.ok("session_create")["id"]
    assert [s["id"] for s in sandbox.json("session", "list")["sessions"]] == [sid]
    sandbox.cli("daemon", "restart", "-y", check=True)
    assert client.ok("session_list")["sessions"][0]["id"] == sid
    sandbox.cli("daemon", "stop", "-y", check=True)
    assert client.ok("daemon_status")["session_count"] == 1


def test_server_recovers_after_a_daemon_stall(daemon, mcp_factory):
    client = mcp_factory()
    client.initialize()
    client.ok("daemon_status")
    daemon.stall()
    try:
        failed, text = client.tool("daemon_status", timeout=60)  # 30s client limit
    finally:
        daemon.resume()
    assert failed and "timed out" in text
    client.ok("daemon_status")
