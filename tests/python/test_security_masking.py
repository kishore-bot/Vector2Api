"""A password, a token and a cookie that a client sends stand in no log and in no
answer: not when the input is refused, not when the method fails with the value in
its message, and not in the way of a request that dev tells."""

import asyncio
import socket
import ssl
from dataclasses import dataclass
from typing import Annotated

from conftest import TCP
from vector2 import App, MinLen, Secret, command, unit


@dataclass
class Login:
    name: Annotated[str, MinLen(2)]
    password: Secret


@unit(path="/")
class Door:
    @command(path="/enter", public=True)
    async def enter(self, login: Login) -> str:
        # What a careless method does: the value in the error and in a log line.
        raise RuntimeError(f"cannot enter with {login!r} {login.password} {login.password!s:>40}")


CANARIES = ("canary-password-0001", "canary-token-0002", "canary-cookie-0003", "7041776200004")


def post(port: int, body: bytes) -> bytes:
    """The whole answer to one POST, head and body."""
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    head = (
        f"POST /enter HTTP/1.1\r\nHost: a\r\nContent-Type: application/json\r\nConnection: close\r\n"
        f"Authorization: Bearer canary-token-0002\r\nCookie: a=canary-cookie-0003\r\nvector2-way: 1\r\n"
        f"Content-Length: {len(body)}\r\n\r\n"
    )
    with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10)) as wire:
        wire.sendall(head.encode() + body)
        got = b""
        while part := wire.recv(65536):
            got += part
    return got


ATTEMPTS = {
    "the method fails": (500, b'{"name":"ann","password":"canary-password-0001"}'),
    "another field is wrong": (422, b'{"name":"a","password":"canary-password-0001"}'),
    "the password has another type": (422, b'{"name":"ann","password":7041776200004}'),
    "the body ends early": (400, b'{"name":"ann","password":"canary-password-0001"'),
    "a field is missing": (422, b'{"password":"canary-password-0001"}'),
}


async def test_no_log_and_no_answer_shows_what_the_client_sent(serving, capfd, caplog):
    async with serving(App(Door, config=TCP)) as (client, _):
        for name, (status, body) in ATTEMPTS.items():
            answer = await asyncio.to_thread(post, client.port, body)
            assert int(answer.split()[1]) == status, (name, answer)
            # The test app runs as `dev`, so the way of the request is told.
            assert b"\r\nvector2-way:" in answer.lower(), (name, answer)
            for canary in CANARIES:
                assert canary.encode() not in answer, (name, canary, answer)
    out, err = capfd.readouterr()
    logs = out + err + caplog.text
    assert "cannot enter" in logs, "the failure itself is in the log"
    for canary in CANARIES:
        assert canary not in logs, canary
