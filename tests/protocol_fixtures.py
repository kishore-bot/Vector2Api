"""Shared operations and callers for the P54 protocol tests. Not a test module."""

import socket

from vector2 import Caller
from vector2.protocols.policy import Operation, Policy

ALICE = Caller("blue", "alice", ("items:read", "items:write"))
READER = Caller("blue", "bob", ("items:read",))
OTHER_TENANT = Caller("red", "carol", ("items:read", "items:write"))
NOBODY = Caller("blue", "dan", ())


async def _list(arguments, caller):
    return {"items": ["a", "b"], "tenant": caller.tenant}


async def _echo(arguments, caller):
    return dict(arguments)


async def _add(arguments, caller):
    return {"added": arguments["name"]}


async def _boom(arguments, caller):
    raise RuntimeError("database password=hunter2")


async def _not_json(arguments, caller):
    return object()


async def _huge(arguments, caller):
    return "x" * (300 * 1024)


def build_policy() -> Policy:
    return Policy([
        Operation("items.list", _list, "items:read", description="List items."),
        Operation("items.echo", _echo, "items:read", params={"text": str, "count": int},
                  required=frozenset({"text"}), description="Echo a text."),
        Operation("items.add", _add, "items:write", params={"name": str}, required=frozenset({"name"}),
                  approval=True, description="Add an item (needs approval)."),
        Operation("items.hidden", _list, "items:read", expose=frozenset()),
        Operation("items.boom", _boom, "items:read"),
        Operation("items.notjson", _not_json, "items:read"),
        Operation("items.huge", _huge, "items:read"),
        Operation("admin.wipe", _add, "admin:all", params={"name": str}, required=frozenset({"name"}),
                  approval=True),
    ])


def resolver(host, port, *args, **kwargs):
    """A fake DNS answer with a public address, so tests never touch the network."""
    return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("93.184.216.34", port))]
