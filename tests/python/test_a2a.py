"""The module `a2a` in a whole app: who may call, what the card shows, and that a
client that leaves a stream stops the run. Needs the modules ai, agents and a2a
installed and VECTOR2_TEST_A2A set; otherwise it is skipped."""

import asyncio
import contextlib
import json
import os
import threading
import time
import ssl
import urllib.error
import urllib.request
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

if not os.environ.get("VECTOR2_TEST_A2A"):
    pytest.skip("VECTOR2_TEST_A2A is not set", allow_module_level=True)

from vector2 import App, Caller, command, query, unit  # noqa: E402
from vector2.agents import Agent, agent  # noqa: E402

TOKENS = {
    "ann": Caller("acme", "ann", ("use", "help")),
    "bob": Caller("acme", "bob", ("use", "help")),
    "eve": Caller("globex", "ann", ("use", "help")),
    "nobody": Caller("acme", "zed", ()),
}
RAN: list[str] = []


@dataclass
class Order:
    id: str


@unit
class Orders:
    @query
    async def get(self) -> Order:
        RAN.append("get")
        return Order("o1")

    @command
    async def hidden(self) -> str:
        return "hidden"


@unit
class Help:
    @agent("SECRET INSTRUCTION", tools=["Orders.get"], allow="help")
    async def ask(self, question: str) -> Agent:
        """Answers about orders."""


@contextlib.contextmanager
def model(delay: float):
    """A model that asks for the tool once, after `delay` seconds, then answers."""

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            time.sleep(delay)
            if any(message["role"] == "tool" for message in body["messages"]):
                message = {"content": "It is o1."}
            else:
                call = {"id": "c1", "type": "function", "function": {"name": "Orders__get", "arguments": "{}"}}
                message = {"content": "", "tool_calls": [call]}
            out = json.dumps({"choices": [{"message": message, "finish_reason": "stop"}],
                              "usage": {"prompt_tokens": 1, "completion_tokens": 1}}).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}/v1"
    finally:
        server.shutdown()
        server.server_close()


def config(base: str) -> str:
    return (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["ai", "agents", "a2a"]\n'
        f'[ai]\nprovider = "openai"\nmodel = "fake"\nbase_url = "{base}"\n'
        '[a2a]\nurl = "https://shop.example/a2a"\nname = "Shop"\ndescription = "Orders."\n'
        'agents = ["Help.ask"]\nroutes = ["Orders.get"]\npermission = "use"\n'
    )


def request(url: str, token: str | None, method: str, params: dict, version: str | None = "1.0"):
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
    made = urllib.request.Request(url + "/a2a", json.dumps(body).encode(), {"content-type": "application/json"})
    if token:
        made.add_header("authorization", f"Bearer {token}")
    if version:
        made.add_header("a2a-version", version)
    return made


# The dev certificate is self-signed.
_TLS = ssl.create_default_context()
_TLS.check_hostname, _TLS.verify_mode = False, ssl.CERT_NONE


def post(url: str, token: str | None, method: str, params: dict, version: str | None = "1.0"):
    try:
        with urllib.request.urlopen(request(url, token, method, params, version), timeout=30, context=_TLS) as reply:
            return reply.status, json.load(reply)
    except urllib.error.HTTPError as error:
        return error.code, None


def message(text: str = "Where is my order?") -> dict:
    return {"message": {"messageId": "m1", "role": "ROLE_USER", "parts": [{"text": text}]}}


@contextlib.asynccontextmanager
async def served(delay: float = 0.0):
    with model(delay) as base:
        app = App(Orders, Help, tokens=TOKENS, config=config(base))
        async with app.serve(port=0) as server:
            async def call(token, method, params, version="1.0"):
                return await asyncio.to_thread(post, server.url, token, method, params, version)

            yield server.url, call


async def test_without_a_token_or_with_a_wrong_one_nothing_runs():
    async with served() as (_, call):
        before = len(RAN)
        for token in (None, "wrong"):
            assert (await call(token, "SendMessage", message()))[0] == 401
        assert (await call("nobody", "SendMessage", message()))[0] == 403
        assert len(RAN) == before


async def test_a_task_is_of_one_user_and_tenant():
    # Without a database a finished run is forgotten, so it is looked at while it works.
    async with served(delay=1.0) as (_, call):
        running = asyncio.create_task(call("ann", "SendMessage", message()))
        tasks = []
        for _ in range(100):
            _, reply = await call("ann", "ListTasks", {})
            tasks = reply["result"]["tasks"]
            if tasks:
                break
            await asyncio.sleep(0.05)
        assert tasks, "the run never showed"
        _, reply = await call("ann", "GetTask", {"id": tasks[0]["id"]})
        assert reply["result"]["id"] == tasks[0]["id"]
        for other in ("bob", "eve"):
            _, reply = await call(other, "GetTask", {"id": tasks[0]["id"]})
            assert reply["error"]["code"] == -32001
            _, reply = await call(other, "ListTasks", {})
            assert reply["result"]["tasks"] == []
        _, reply = await running
        assert reply["result"]["task"]["status"]["state"] == "TASK_STATE_COMPLETED"


async def test_an_old_version_is_refused():
    async with served() as (_, call):
        _, reply = await call("ann", "SendMessage", message(), version=None)
        assert reply["error"]["code"] == -32009


async def test_the_card_is_public_and_shows_nothing_of_the_inside():
    async with served() as (url, _):
        def card():
            with urllib.request.urlopen(url + "/.well-known/agent-card.json", timeout=30, context=_TLS) as reply:
                return reply.read().decode()

        text = await asyncio.to_thread(card)
        assert "Help.ask" in text and "Orders.get" in text
        for inside in ("SECRET INSTRUCTION", "Orders.hidden", "fake", '"help"', '"use"'):
            assert inside not in text


async def test_a_client_that_leaves_a_stream_stops_the_run():
    async with served(delay=1.0) as (url, call):
        # A client that stays: the agent does run the tool.
        before = len(RAN)
        await call("ann", "SendMessage", message())
        assert len(RAN) == before + 1
        before = len(RAN)

        def leave():
            with urllib.request.urlopen(request(url, "ann", "SendStreamingMessage", message()), timeout=30, context=_TLS) as reply:
                reply.readline()

        await asyncio.to_thread(leave)
        await asyncio.sleep(3)
        assert len(RAN) == before, "the tool ran after the client had left"
