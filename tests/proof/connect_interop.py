"""Independent proof: `[connect]` against the official SDK servers (mcp 2.x and a2a-sdk 1.x).

The SDK servers run as child processes under the interop venv, named by VECTOR_INTEROP_PYTHON. This file
is the driver (pytest, in the app venv) and, with `--serve`, the child. Everything is on loopback with a
throw-away certificate and random ports, and the children are always stopped. The hosts in the config are
names only: a test transport connects each name to its loopback port. Test helper only: not product code.
"""

import sys

if __name__ == "__main__" and sys.argv[1:2] == ["--serve"]:  # the child: runs in the SDK venv
    import asyncio
    import datetime
    import json
    import uuid
    from pathlib import Path

    def _certificate(directory: Path, names: list[str]) -> None:
        from cryptography import x509
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import ec
        from cryptography.x509.oid import NameOID

        key = ec.generate_private_key(ec.SECP256R1())
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "localhost")])
        now = datetime.datetime.now(datetime.UTC)
        cert = (
            x509.CertificateBuilder().subject_name(subject).issuer_name(subject)
            .public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(minutes=5))
            .not_valid_after(now + datetime.timedelta(days=1))
            .add_extension(x509.SubjectAlternativeName([x509.DNSName(n) for n in names]), critical=False)
            .sign(key, hashes.SHA256())
        )
        (directory / "cert.pem").write_bytes(cert.public_bytes(serialization.Encoding.PEM))
        (directory / "key.pem").write_bytes(key.private_bytes(
            serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))

    HOSTS = ("weather-stateless.example", "weather-session.example", "agent.example")

    def _mcp(stateless: bool):
        from mcp.server.mcpserver import MCPServer
        from pydantic import BaseModel

        class Forecast(BaseModel):
            city: str
            temp: int
            days: int

        class Place(BaseModel):
            name: str
            lat: float
            lon: float

        server = MCPServer("weather")

        @server.tool()
        def forecast(city: str, days: int | None = None) -> Forecast:
            return Forecast(city=city, temp=21, days=days or 1)

        @server.tool()
        def place_forecast(place: Place) -> Forecast:
            return Forecast(city=place.name, temp=21, days=1)

        @server.tool(structured_output=False)
        def note(city: str) -> str:
            return f"Clear skies over {city}."

        from mcp.server.transport_security import TransportSecuritySettings

        security = TransportSecuritySettings(allowed_hosts=list(HOSTS))  # the Host names of this test
        app = server.streamable_http_app(stateless_http=stateless, json_response=True,
                                         transport_security=security)
        return app if stateless else _legacy_only(app)

    def _legacy_only(app):
        """The session server speaks 2025-11-25 only: a 2026-07-28 envelope gets the spec's -32022 error,
        so the client must use the initialize handshake (as with older servers)."""
        async def wrapped(scope, receive, send):
            if scope["type"] != "http":
                return await app(scope, receive, send)
            body = b""
            while True:
                message = await receive()
                body += message.get("body", b"")
                if not message.get("more_body"):
                    break
            try:
                payload = json.loads(body)
            except ValueError:
                payload = None
            meta = ((payload or {}).get("params") or {}).get("_meta") or {}
            if meta.get("io.modelcontextprotocol/protocolVersion") == "2026-07-28":
                reply = json.dumps({"jsonrpc": "2.0", "id": payload.get("id"), "error": {
                    "code": -32022, "message": "this server speaks 2025-11-25 and the initialize handshake"}}).encode()
                await send({"type": "http.response.start", "status": 200, "headers": [
                    (b"content-type", b"application/json"), (b"content-length", str(len(reply)).encode())]})
                await send({"type": "http.response.body", "body": reply})
                return
            pending = [{"type": "http.request", "body": body, "more_body": False}]

            async def replay():
                return pending.pop() if pending else await receive()
            await app(scope, replay, send)
        return wrapped

    def _agent():
        from a2a.helpers.proto_helpers import new_artifact, new_data_part, new_task, new_text_artifact
        from a2a.server.agent_execution.agent_executor import AgentExecutor
        from a2a.server.request_handlers import DefaultRequestHandlerV2
        from a2a.server.routes import create_agent_card_routes, create_jsonrpc_routes
        from a2a.server.tasks import InMemoryTaskStore
        from a2a.types.a2a_pb2 import AgentCapabilities, AgentCard, AgentInterface, AgentSkill, TaskState
        from starlette.applications import Starlette

        class Weather(AgentExecutor):
            async def execute(self, context, event_queue):
                request = json.loads(context.get_user_input())  # our plain text part: {operation, arguments}
                if request["operation"] == "chat":
                    artifact = new_text_artifact("answer", "Sunny in Oslo.")
                else:
                    value = {"city": request["arguments"]["city"], "temp": 21, "days": 1}
                    artifact = new_artifact([new_data_part(value)], "answer")
                await event_queue.enqueue_event(new_task(
                    context.task_id or uuid.uuid4().hex, context.context_id or uuid.uuid4().hex,
                    TaskState.TASK_STATE_COMPLETED, artifacts=[artifact]))

            async def cancel(self, context, event_queue):
                raise NotImplementedError

        card = AgentCard(
            name="Weather agent", description="Official SDK agent", version="1.0.0",
            supported_interfaces=[AgentInterface(url="https://agent.example/", protocol_binding="JSONRPC",
                                                 protocol_version="1.0")],
            default_input_modes=["text/plain"], default_output_modes=["text/plain"],
            capabilities=AgentCapabilities(streaming=False),
            skills=[AgentSkill(id="chat", name="chat", description="Talk about the weather.", tags=["weather"]),
                    AgentSkill(id="forecast", name="forecast", description="Forecast for a city.", tags=["weather"])],
        )
        handler = DefaultRequestHandlerV2(agent_executor=Weather(), task_store=InMemoryTaskStore(), agent_card=card)
        return Starlette(routes=create_agent_card_routes(card) + create_jsonrpc_routes(handler, rpc_url="/"))

    async def _main(directory: Path, ports: dict[str, int]) -> None:
        import uvicorn

        names = sorted(ports)
        _certificate(directory, names)
        apps = {"weather-stateless.example": _mcp(True), "weather-session.example": _mcp(False),
                "agent.example": _agent()}
        servers = [uvicorn.Server(uvicorn.Config(apps[name], host="127.0.0.1", port=ports[name],
                                                 ssl_certfile=str(directory / "cert.pem"),
                                                 ssl_keyfile=str(directory / "key.pem"),
                                                 log_level="warning", lifespan="on")) for name in names]
        tasks = [asyncio.ensure_future(server.serve()) for server in servers]
        while not all(server.started for server in servers):
            await asyncio.sleep(0.05)
        print("READY", flush=True)
        await asyncio.gather(*tasks)

    _directory, _ports = Path(sys.argv[2]), json.loads(sys.argv[3])
    asyncio.run(_main(_directory, _ports))
    raise SystemExit(0)

import dataclasses  # noqa: E402
import http.client  # noqa: E402
import json  # noqa: E402
import os  # noqa: E402
import socket  # noqa: E402
import ssl  # noqa: E402
import subprocess  # noqa: E402
import tempfile  # noqa: E402
from pathlib import Path  # noqa: E402

import pytest  # noqa: E402
from vector2 import App, Caller, query, unit  # noqa: E402
from vector2.ai.connect import Connections, read_connections  # noqa: E402
from vector2.web.client import OutboundError, Response  # noqa: E402

INTEROP = os.environ.get("VECTOR_INTEROP_PYTHON")
pytestmark = pytest.mark.skipif(not INTEROP, reason="set VECTOR_INTEROP_PYTHON to the SDK venv python")
HOSTS = ("weather-stateless.example", "weather-session.example", "agent.example")


@dataclasses.dataclass
class Forecast:
    city: str
    temp: int
    days: int


def _free_ports(count: int) -> list[int]:
    found = []
    sockets = []
    for _ in range(count):
        probe = socket.socket()
        probe.bind(("127.0.0.1", 0))
        sockets.append(probe)
        found.append(probe.getsockname()[1])
    for probe in sockets:
        probe.close()
    return found


def _loopback(ports: dict[str, int], cafile: str):
    """A transport for the test only: each host name goes to its loopback port, verified with our test CA."""
    from vector2.web.client import Target

    context = ssl.create_default_context(cafile=cafile)

    def transport(target: Target, method: str, headers, body, timeout: float, max_bytes: int) -> Response:
        sock = socket.create_connection(("127.0.0.1", ports[target.host]), timeout=timeout)
        try:
            tls = context.wrap_socket(sock, server_hostname=target.host)
            lines = [f"{method} {target.path} HTTP/1.1", f"Host: {target.host}", "Connection: close"]
            lines += [f"{key}: {value}" for key, value in headers.items()]
            if body is not None:
                lines.append(f"Content-Length: {len(body)}")
            tls.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + (body or b""))
            reply = http.client.HTTPResponse(tls, method=method)
            reply.begin()
            data = reply.read(max_bytes + 1)
            if len(data) > max_bytes:
                raise OutboundError("The answer is too large")
            return Response(reply.status, {k.lower(): v for k, v in reply.getheaders()}, data)
        finally:
            sock.close()

    return transport


def _resolve(host, port, *args, **kwargs):
    return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", port))]


def _table(name: str, pins: dict | None = None) -> dict:
    tables = {
        "stateless": {"kind": "mcp", "url": f"https://{HOSTS[0]}/mcp",
                      "tools": ["forecast", "place_forecast", "note"]},
        "session": {"kind": "mcp", "url": f"https://{HOSTS[1]}/mcp", "tools": ["forecast", "note"]},
        "agent": {"kind": "a2a", "url": f"https://{HOSTS[2]}/", "tools": ["chat", "forecast"]},
    }
    table = dict(tables[name])
    if pins is not None:
        table["pins"] = pins
    return table


async def _pins(transport, ports) -> dict[str, dict[str, str]]:
    """Step one of the pins workflow: list every connection without pins, then print their digests."""
    raw = {name: _table(name) for name in ("stateless", "session", "agent")}
    plain = Connections(read_connections(raw, require_pins=False), transport=transport,
                        resolve=_resolve, _allow_private=True)
    found = {}
    for name in raw:
        digests = await plain.digests(name)
        found[name] = {tool: digest for tool, (_, digest) in digests.items()}
    return found


@pytest.fixture
def sdk_servers(tmp_path):
    """The SDK servers as one child process; always stopped when the test ends."""
    ports = dict(zip(HOSTS, _free_ports(len(HOSTS))))
    process = subprocess.Popen(
        [INTEROP, str(Path(__file__).resolve()), "--serve", str(tmp_path), json.dumps(ports)],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    try:
        line = process.stdout.readline()
        if line.strip() != "READY":
            process.kill()
            raise AssertionError("the SDK servers did not start: " + process.stderr.read()[-2000:])
        yield ports, str(tmp_path / "cert.pem")
    finally:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=10)


async def test_official_sdk_servers_answer_through_a_connections_field(sdk_servers, tls):
    ports, cafile = sdk_servers
    transport = _loopback(ports, cafile)
    pins = await _pins(transport, ports)
    specs = read_connections({name: _table(name, pins[name]) for name in pins})
    connections = Connections(specs, transport=transport, resolve=_resolve, _allow_private=True)

    @unit
    class Trips:
        connect: Connections

        @query
        async def plan(self, caller: Caller, city: str) -> dict:
            stateless = await self.connect.call("stateless", "forecast", {"city": city, "days": 2}, into=Forecast)
            place = await self.connect.call("stateless", "place_forecast",
                                            {"place": {"name": city, "lat": 59.9, "lon": 10.7}}, into=Forecast)
            session = await self.connect.call("session", "forecast", {"city": city}, into=Forecast)
            note = await self.connect.call("session", "note", {"city": city})
            chat = await self.connect.call("agent", "chat", {"city": city})
            agent = await self.connect.call("agent", "forecast", {"city": city}, into=Forecast)
            return {
                "stateless": dataclasses.asdict(stateless.data), "place": dataclasses.asdict(place.data),
                "session": dataclasses.asdict(session.data), "note": note.text,
                "chat": chat.text, "agent": dataclasses.asdict(agent.data),
            }

    app = App(Trips, provide=[connections], tokens={"blue": Caller("blue", "alice", ())})
    async with app.serve(**tls.files) as server:
        reply = await tls.get(server.port, "/trips/plan?city=Oslo", token="blue")
    assert reply.status == 200, reply.body
    answer = json.loads(reply.body)
    assert answer["stateless"] == {"city": "Oslo", "temp": 21, "days": 2}
    assert answer["place"] == {"city": "Oslo", "temp": 21, "days": 1}
    assert answer["session"] == {"city": "Oslo", "temp": 21, "days": 1}
    assert answer["note"] == "Clear skies over Oslo."
    assert answer["chat"] == "Sunny in Oslo."
    assert answer["agent"] == {"city": "Oslo", "temp": 21, "days": 1}
    # Both MCP paths were used: the stateless server took the 2026-07-28 envelope, the session server the handshake.
    assert connections.protocol("stateless") == "2026-07-28"
    assert connections.protocol("session") == "2025-11-25"
    print("PROTOCOLS", connections.protocol("stateless"), connections.protocol("session"))
