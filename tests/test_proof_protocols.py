"""P54 proof: official clients talk to our protocol routes through the HTTP/3 engine.

Clients (the `proof` extra): a2a-sdk 0.3.26 (A2A 0.3.0), ag-ui-protocol 1.0.0 (event types), jsonrpcclient
4.2.1 (JSON-RPC 2.0), utcp 1.2.0 with utcp-http 1.1.15. The engine answers HTTP/3 only, so every request
goes through tests/proof/h3_proxy.py (curl --http3-only to the engine, TLS/HTTP1.1 to the client).
Skips when a client is missing or curl has no HTTP/3.
"""

import asyncio
import json
import os
import socket
import sys
import tempfile
import uuid
from contextlib import asynccontextmanager
from pathlib import Path

import pytest

httpx = pytest.importorskip("httpx", reason="install the proof extra")
a2a_client = pytest.importorskip("a2a.client", reason="install the proof extra (a2a-sdk 0.3.x)")
agui_core = pytest.importorskip("ag_ui.core", reason="install the proof extra (ag-ui-protocol)")
jsonrpc = pytest.importorskip("jsonrpcclient", reason="install the proof extra (jsonrpcclient)")
utcp_client = pytest.importorskip("utcp.utcp_client", reason="install the proof extra (utcp)")
pytest.importorskip("utcp_http", reason="install the proof extra (utcp-http)")

sys.path.insert(0, str(Path(__file__).parent / "proof"))
from h3_proxy import H3Front, curl_with_http3  # noqa: E402

from vector2 import App, Caller  # noqa: E402
from vector2.api.certificate import dev_certificate  # noqa: E402
from vector2.protocols.a2a import A2AServer  # noqa: E402
from vector2.protocols.policy import Operation, Policy  # noqa: E402
from vector2.protocols.serve import a2a_card_unit, a2a_unit, agui_unit, jsonrpc_unit, utcp_unit  # noqa: E402
from vector2.testing import TestApp  # noqa: E402

pytestmark = pytest.mark.skipif(not curl_with_http3(), reason="curl with HTTP/3 is needed to reach the engine")

TOKEN = "p54-proof-token"


async def add(params, caller):
    return {"sum": params["a"] + params["b"]}


def _free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@asynccontextmanager
async def running():
    """Start the app (engine over HTTP/3) and its HTTPS front. Yields (base URL, certificate path)."""
    port = _free_port()
    base = f"https://127.0.0.1:{port}"
    policy = Policy([Operation(name="add", handler=add, permission="math", params={"a": int, "b": int},
                               required=frozenset({"a", "b"}), description="Add two integers.")])
    server = A2AServer(policy, name="Vector2 proof", description="P54 proof agent", url=base + "/protocols/a2a",
                       skills=["add"])
    app = App(jsonrpc_unit(policy), a2a_unit(server), a2a_card_unit(server), agui_unit(policy),
              utcp_unit(policy, base_url=base), tokens={TOKEN: Caller("proof", "alice", ("math",))})
    async with TestApp(app) as engine:
        origin, cert = engine._endpoint
        front_dir = Path(tempfile.mkdtemp(prefix="p54-front-"))
        front_cert, front_key = dev_certificate(front_dir)
        front = H3Front(origin, str(cert), str(front_cert), str(front_key), port).start()
        # The clients trust the front's dev certificate (httpx and the UTCP client read SSL_CERT_FILE).
        # aiohttp (used by the UTCP HTTP plugin) builds its default context at import: trust the dev cert there.
        import aiohttp.connector

        aiohttp.connector._SSL_CONTEXT_VERIFIED.load_verify_locations(cafile=str(front_cert))
        saved = os.environ.get("SSL_CERT_FILE")
        os.environ["SSL_CERT_FILE"] = str(front_cert)
        try:
            yield base, str(front_cert)
        finally:
            front.stop()
            if saved is None:
                os.environ.pop("SSL_CERT_FILE", None)
            else:
                os.environ["SSL_CERT_FILE"] = saved


def _context(cert: str):
    """The TLS context that trusts the front's dev certificate."""
    import ssl

    return ssl.create_default_context(cafile=cert)


def _auth() -> dict:
    return {"authorization": f"Bearer {TOKEN}"}


# a2a-sdk 0.3.26 marks A2AClient deprecated (ClientFactory replaces it); the wire calls are the same.
@pytest.mark.filterwarnings("ignore::DeprecationWarning")
def test_a2a_sdk_card_message_task_and_refusals():
    from a2a.types import (DataPart, GetTaskRequest, Message, MessageSendParams, Part, Role,
                           SendMessageRequest, TaskQueryParams)
    from a2a.client import A2ACardResolver, A2AClient

    async def scenario():
        async with running() as (base, cert):
            async with httpx.AsyncClient(verify=_context(cert), headers=_auth(), timeout=30) as http:
                card = await A2ACardResolver(http, base).get_agent_card()
                assert card.name == "Vector2 proof"
                assert card.protocol_version == "0.3.0"
                client = A2AClient(httpx_client=http, agent_card=card)

                def message(operation, arguments):
                    return SendMessageRequest(id=uuid.uuid4().hex, params=MessageSendParams(message=Message(
                        role=Role.user, message_id=uuid.uuid4().hex,
                        parts=[Part(root=DataPart(data={"operation": operation, "arguments": arguments}))])))

                done = await client.send_message(message("add", {"a": 2, "b": 3}))
                task = done.root.result
                assert task.status.state.value == "completed"
                assert task.artifacts[0].parts[0].root.data == {"sum": 5}

                refused = await client.send_message(message("nope", {}))
                assert refused.root.result.status.state.value == "failed"

                fetched = await client.get_task(GetTaskRequest(id=uuid.uuid4().hex,
                                                               params=TaskQueryParams(id=task.id)))
                assert fetched.root.result.id == task.id
                assert fetched.root.result.status.state.value == "completed"

                finished = await client.get_task(GetTaskRequest(id=uuid.uuid4().hex,
                                                                params=TaskQueryParams(id=task.id)))
                assert finished.root.result.status.state.value == "completed"

    asyncio.run(scenario())


@pytest.mark.filterwarnings("ignore::DeprecationWarning")
def test_a2a_sdk_streams_message_stream_events():
    from a2a.types import DataPart, Message, MessageSendParams, Part, Role, SendStreamingMessageRequest
    from a2a.client import A2ACardResolver, A2AClient

    async def scenario():
        async with running() as (base, cert):
            async with httpx.AsyncClient(verify=_context(cert), headers=_auth(), timeout=30) as http:
                card = await A2ACardResolver(http, base).get_agent_card()
                client = A2AClient(httpx_client=http, agent_card=card)
                request = SendStreamingMessageRequest(id=uuid.uuid4().hex, params=MessageSendParams(message=Message(
                    role=Role.user, message_id=uuid.uuid4().hex,
                    parts=[Part(root=DataPart(data={"operation": "add", "arguments": {"a": 4, "b": 4}}))])))
                kinds = []
                async for chunk in client.send_message_streaming(request):
                    result = chunk.root.result
                    kinds.append((result.kind, getattr(getattr(result, "status", None), "state", None)
                                  and result.status.state.value))
                return kinds

    kinds = asyncio.run(scenario())
    assert kinds[0] == ("status-update", "working")
    assert kinds[-1] == ("status-update", "completed")
    assert any(kind == "artifact-update" for kind, _ in kinds)


def test_ag_ui_events_validate_with_the_official_types():
    from pydantic import TypeAdapter
    from ag_ui.core import Event, RunAgentInput

    async def scenario():
        async with running() as (base, cert):
            async with httpx.AsyncClient(verify=_context(cert), headers=_auth(), timeout=30) as http:
                # @stream answers one JSON value per line unless the client asks for text/event-stream.
                sse = {"accept": "text/event-stream"}
                get = await http.get(f"{base}/protocols/agui/run", headers=sse,
                                     params={"operation": "add", "arguments": json.dumps({"a": 1, "b": 2})})
                assert get.status_code == 200, get.text
                run_input = RunAgentInput(thread_id="t-1", run_id="r-1", state={}, messages=[], tools=[],
                                          context=[], forwarded_props={"operation": "add",
                                                                       "arguments": {"a": 5, "b": 6}})
                post = await http.post(f"{base}/protocols/agui/run", headers=sse,
                                       json=run_input.model_dump(by_alias=True, exclude_none=True))
                assert post.status_code == 200, post.text
                return get.text, post.text

    texts = asyncio.run(scenario())
    adapter = TypeAdapter(Event)
    for text in texts:
        frames = [line[len("data: "):] for line in text.splitlines() if line.startswith("data: ")]
        assert frames, text
        for frame in frames:
            adapter.validate_python(json.loads(frame))


def test_jsonrpc_2_0_answers_pass_an_independent_parser():
    async def scenario():
        async with running() as (base, cert):
            async with httpx.AsyncClient(verify=_context(cert), headers=_auth(), timeout=30) as http:
                listed = await http.post(f"{base}/protocols/jsonrpc", json={
                    "jsonrpc": "2.0", "id": 1, "method": "operations.list"})
                called = await http.post(f"{base}/protocols/jsonrpc", json={
                    "jsonrpc": "2.0", "id": "two", "method": "operations.call",
                    "params": {"name": "add", "arguments": {"a": 7, "b": 8}}})
                unknown = await http.post(f"{base}/protocols/jsonrpc", json={
                    "jsonrpc": "2.0", "id": 3, "method": "no.such"})
                return listed.json(), called.json(), unknown.json()

    listed, called, unknown = asyncio.run(scenario())
    for payload in (listed, called, unknown):
        assert payload["jsonrpc"] == "2.0"
        assert jsonrpc.parse(payload) is not None
    assert isinstance(jsonrpc.parse(listed), jsonrpc.Ok)
    assert isinstance(jsonrpc.parse(called), jsonrpc.Ok) and jsonrpc.parse(called).result == {"sum": 15}
    assert isinstance(jsonrpc.parse(unknown), jsonrpc.Error)


def test_utcp_client_reads_the_manual_and_calls_a_tool():
    from utcp.utcp_client import UtcpClient
    from utcp_http.http_call_template import HttpCallTemplate

    async def scenario():
        async with running() as (base, cert):
            # The manual is HTTPS: the client gets it through the front, with the dev certificate trusted.
            # The manual's auth block names the variable VECTOR2_TOKEN; the client supplies it here.
            client = await UtcpClient.create(config={"variables": {"vector2_VECTOR2_TOKEN": TOKEN}})  # the client prefixes variables with the manual name
            try:
                template = HttpCallTemplate(name="vector2", url=f"{base}/protocols/utcp/manual",
                                            http_method="GET", headers=_auth(), content_type="application/json")
                result = await client.register_manual(template)
                assert result.success, result
                return await client.call_tool("vector2.add", {"body": {"a": 9, "b": 1}})
            finally:
                await client.close()

    assert asyncio.run(scenario()) == {"sum": 10}
