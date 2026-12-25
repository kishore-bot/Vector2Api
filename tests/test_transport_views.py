"""Safe transport declarations and opt-in listener startup."""

import asyncio
import sys

import pytest

from vector2 import App, Flow, query, stream, unit
from vector2.api.docs import render
from vector2.api.explain import explain
from vector2.cli.dashboard_data import graph
from vector2.devtools.guard.guard import Guard, Policy
from vector2.devtools.mcp.project import inspect_project
from vector2.config.settings import Config
from vector2.core.errors import StartupError


@unit
class Feed:
    @query(public=True)
    def size(self) -> int:
        return 1

    @stream(public=True)
    async def items(self) -> Flow[int]:
        yield 1


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_transport_views_report_protocols_without_settings_values(tmp_path):
    origin = "https://client.test"
    config = tmp_path / "vector.toml"
    config.write_text(f'[server]\nwebsocket_origins = ["{origin}"]\nwebtransport_port = 0\n', encoding="utf-8")
    (tmp_path / "app.py").write_text(
        "from vector2 import App, Flow, stream, unit\n"
        "@unit\nclass Feed:\n    @stream(public=True)\n"
        "    async def items(self) -> Flow[int]:\n        yield 1\n"
        "app = App(Feed)\n",
        encoding="utf-8",
    )
    app = App(Feed, config=config)
    expected = ["WebSocket", "WebTransport", "SSE"]
    assert inspect_project(tmp_path)["transports"] == expected
    assert Guard(tmp_path, Policy()).check("live")["transports"] == expected
    for output in (explain(app), render(app), "\n".join(graph(tmp_path, "routes"))):
        assert all(name in output for name in expected)
        assert origin not in output


@pytest.mark.parametrize("origin", ["*", "https://client.test/", "https://user@client.test",
                                    "https://client.test:0", "ftp://client.test"])
def test_websocket_origin_config_rejects_non_origins(origin):
    with pytest.raises(StartupError, match="websocket_origins"):
        Config({"server": {"websocket_origins": [origin]}})


async def test_no_tcp_listener_without_opt_in(tls):
    async with App(Feed, config={}).serve(**tls.files) as server:
        assert server.webtransport_port is None
        with pytest.raises(ConnectionRefusedError):
            await asyncio.open_connection("127.0.0.1", server.port)
        assert (await tls.get(server.port, "/feed/size")).json == 1
