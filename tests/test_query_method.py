"""The QUERY method (RFC 10008): a `@query` that takes a body is served with QUERY.

curl is the client for the engine. Each answer is read with its status line and headers.
"""

import asyncio
import json
import ssl
import urllib.request
from dataclasses import dataclass

import pytest

from vector2 import App, Reply, Request, cached, command, query, raw, unit
from vector2.api.collections import bruno, postman
from vector2.api.explain import explain
from vector2.api.openapi import openapi
from vector2.devtools.mcp import operations as mcp_operations, project as mcp_project
from vector2.cli.call import call as vector_call
from vector2.devtools.guard.task import check_task
from vector2.devtools.scaffold.new import new_project
from vector2.cli.release_contracts import require_compatible
from vector2.core.graph import Graph
from vector2.core.plan import compile_units
from vector2.web import cors
from vector2.web.settings import CorsSettings
from vector2.core.osfs import selector_loop_factory

JSON = ("-H", "content-type: application/json")


@dataclass
class Find:
    word: str
    times: int = 1


@unit(path="/search")
class Search:
    @query(public=True)
    async def find(self, ask: Find, prefix: str = "") -> list[str]:
        return [prefix + ask.word] * ask.times

    @query(public=True)
    def hello(self) -> str:
        return "hi"

    @query(public=True, path="/both")
    def both_get(self) -> str:
        return "get"

    @query(public=True, path="/both")
    def both_query(self, ask: Find) -> str:
        return f"query {ask.word}"

    @command(public=True)
    def save(self, ask: Find) -> str:
        return ask.word

    @raw("QUERY", "/raw", public=True)
    def raw_query(self, request: Request) -> Reply:
        return Reply(200, (("content-type", "text/plain"),), request.body)


async def send(tls, port, method, path, *options):
    """Sends one request and returns (status, headers, body) with lower-case header names."""
    flags = ["-I"] if method == "HEAD" else ["-i", "-X", method]
    process = await tls.start(port, path, *flags, *options)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    headers: dict[str, list[str]] = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name:
            headers.setdefault(name.lower(), []).append(value.strip())
    return int(lines[0].split()[1]), headers, body


def serve(app, tls, main):
    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def operations(*units):
    return {op.name: op for op in compile_units(Graph(list(units), []))}


def test_a_query_with_a_body_is_served_with_query_and_one_without_with_get():
    found = operations(Search)
    assert found["Search.find"].method == "QUERY"
    assert found["Search.both_query"].method == "QUERY"
    assert found["Search.hello"].method == "GET"
    assert found["Search.both_get"].method == "GET"
    assert found["Search.save"].method == "POST"
    # A read stays a read: it does not run in a write transaction.
    assert not found["Search.find"].fresh


def test_query_over_http3(tls):
    async def main(server):
        port = server.port
        status, headers, body = await send(tls, port, "QUERY", "/search/find?prefix=x", *JSON,
                                           "--data", '{"word": "a", "times": 2}')
        assert status == 200 and json.loads(body) == ["xa", "xa"]
        assert headers["accept-query"] == ['"application/json"']

        # GET and HEAD are not answered by the QUERY route.
        for method in ("GET", "HEAD"):
            status, headers, _ = await send(tls, port, method, "/search/find")
            assert status == 405
            assert "QUERY" in headers["allow"][0]

        # A path with both: GET gets the GET route, QUERY the QUERY route.
        assert (await send(tls, port, "GET", "/search/both"))[2] == b'"get"'
        status, _, body = await send(tls, port, "QUERY", "/search/both", *JSON, "--data", '{"word": "b"}')
        assert status == 200 and body == b'"query b"'
        status, headers, _ = await send(tls, port, "POST", "/search/both", *JSON, "--data", "{}")
        assert status == 405 and set(headers["allow"][0].split(", ")) == {"GET", "QUERY"}

        # The body is the query, and its content type must say JSON.
        status, headers, _ = await send(tls, port, "QUERY", "/search/find", "-H", "content-type: text/plain",
                                        "--data", '{"word": "a"}')
        assert status == 415 and headers["accept-query"] == ['"application/json"']
        status, headers, body = await send(tls, port, "QUERY", "/search/find", "-H", "content-type:",
                                           "--data", '{"word": "a"}')
        assert status == 400 and headers["accept-query"] == ['"application/json"']
        assert json.loads(body)["error"]["fields"][0]["field"] == "content-type"
        status, _, _ = await send(tls, port, "QUERY", "/search/find", *JSON, "--data", '{"word":')
        assert status == 400
        status, _, _ = await send(tls, port, "QUERY", "/search/find", *JSON)
        assert status == 400

        # A @query without a body is still a GET, and has no body.
        assert (await send(tls, port, "GET", "/search/hello"))[2] == b'"hi"'
        assert (await send(tls, port, "QUERY", "/search/hello", *JSON, "--data", "{}"))[0] == 405

        # A raw QUERY route reads bytes, so it does not name a media type.
        status, headers, body = await send(tls, port, "QUERY", "/search/raw", "--data", "plain words")
        assert status == 200 and body == b"plain words" and "accept-query" not in headers

    serve(App(Search), tls, main)


def test_the_method_cache_is_keyed_on_the_query_body(tls):
    asked = []

    @unit(path="/cached")
    class Cached:
        @cached(ttl="1m", share="public")
        @query(public=True, path="/")
        async def look(self, ask: Find) -> list[str]:
            asked.append(ask.word)
            return [ask.word] * ask.times

    async def main(server):
        async def look(word):
            status, _, body = await send(tls, server.port, "QUERY", "/cached", *JSON,
                                         "--data", json.dumps({"word": word}))
            assert status == 200
            return json.loads(body)

        assert await look("a") == ["a"]
        assert await look("a") == ["a"]
        assert asked == ["a"]
        assert await look("b") == ["b"]
        assert asked == ["a", "b"]

    serve(App(Cached, config={}), tls, main)


def test_vector_call_and_mcp_tools_send_query(tls):
    app = App(Search)

    async def main(server):
        origin = f"https://localhost:{server.port}"
        status, text = await asyncio.to_thread(
            vector_call, app, "Search.find", ["prefix=y"], url=origin, data='{"word": "c"}',
            token=None, ca=tls.cert, timeout=10,
        )
        assert status == 200 and json.loads(text) == ["yc"]
        # A QUERY operation is a read tool, offered where a GET one is: from level execute.
        selected = ["Search.find", "Search.hello", "Search.save"]
        tools = mcp_operations.AppTools(app, selected, url=origin, ca=tls.cert, token=None, level="execute")
        assert [tool["name"] for tool in tools.tools] == ["app.Search.find", "app.Search.hello"]
        assert "body" in tools.tools[0]["inputSchema"]["required"]
        answer = await asyncio.to_thread(tools.call, "app.Search.find", {"body": {"word": "d", "times": 2}})
        assert answer == {"value": ["d", "d"]}
        assert mcp_operations.AppTools(app, selected, url=origin, ca=tls.cert, token=None, level="read").tools == []

    serve(app, tls, main)


def test_graphql_puts_a_query_operation_under_query(tls):
    pytest.importorskip("graphql")
    from vector2.api.graphql import graphql_contracts

    contract = graphql_contracts(App(Search))
    query_type = contract.sdl.split("type Query {", 1)[1].split("}", 1)[0]
    mutation_type = contract.sdl.split("type Mutation {", 1)[1].split("}", 1)[0]
    assert "Search_find(" in query_type and "Search_find" not in mutation_type
    assert "Search_save(" in mutation_type
    app = App(Search, config={"server": {"http_tcp": True, "graphql": True}})

    async def main(server):
        document = json.dumps({"query": '{ Search_find(body: {word: "e", times: 2}, query_prefix: "z") }'})
        request = urllib.request.Request(
            f"https://localhost:{server.port}/graphql", data=document.encode(), method="POST",
            headers={"content-type": "application/json"},
        )
        context = ssl.create_default_context(cafile=tls.cert)

        def post():
            with urllib.request.urlopen(request, context=context, timeout=10) as answer:
                return json.loads(answer.read())

        assert await asyncio.to_thread(post) == {"data": {"Search_find": ["ze", "ze"]}}

    serve(app, tls, main)


def test_openapi_puts_query_operations_under_query(tmp_path):
    document = openapi(App(Search))
    assert document["openapi"] == "3.2.0"
    find = document["paths"]["/search/find"]
    assert list(find) == ["query"]
    assert find["query"]["requestBody"]["content"]["application/json"]["schema"]["required"] == ["word"]
    assert [p["name"] for p in find["query"]["parameters"]] == ["prefix"]
    assert sorted(document["paths"]["/search/both"]) == ["get", "query"]

    @unit
    class Plain:
        @query(public=True)
        def hello(self) -> str:
            return "hi"

    baseline = openapi(App(Plain))
    assert baseline["openapi"] == "3.1.0"
    # Adding a QUERY operation (and so OpenAPI 3.2) keeps the release check compatible.
    path = tmp_path / "baseline.json"
    path.write_text(json.dumps(baseline), encoding="utf-8")
    require_compatible(path, openapi(App(Plain, Search)))


def test_collections_send_query_where_the_client_has_it():
    app = App(Search)
    methods = {item["name"]: item["request"]["method"] for item in postman(app)["item"]}
    assert methods["Search.find"] == "QUERY" and methods["Search.hello"] == "GET"
    files = {name.split("-", 1)[1]: text for name, text in bruno(app).items() if name.endswith(".bru")}
    assert "http {\n  method: QUERY\n  url: {{base_url}}/search/find\n  body: json" in files["search-find.bru"]
    assert "get {\n  url: {{base_url}}/search/hello" in files["search-hello.bru"]


def test_explain_and_cors_defaults_know_query():
    assert "OpenAPI 3.2, Postman 2.1 and Bruno" in explain(App(Search))
    defaults = CorsSettings(origins=["https://app.example.com"])
    policy = cors.policy(origins=defaults.origins, methods=defaults.methods, headers=defaults.headers,
                         expose=defaults.expose, credentials=defaults.credentials, max_age=defaults.max_age)
    headers = cors.preflight_headers(policy, "https://app.example.com", "QUERY", "content-type")
    assert "QUERY" in headers["Access-Control-Allow-Methods"].split(", ")


BODY_QUERIES = """
    @query(public=True, path="/item")
    def plain(self) -> str:
        return ""

    @query(public=True, path="/item")
    def search(self, greeting: Greeting) -> str:
        return greeting.text
"""


def test_static_checks_see_a_query_with_a_body_as_query(tmp_path):
    new_project("shop", tmp_path)
    root = tmp_path / "shop"
    path = root / "features" / "hello" / "unit.py"
    source = path.read_text(encoding="utf-8")
    # `Greeting` is a dataclass in another file of the project.
    path.write_text(source + BODY_QUERIES, encoding="utf-8")
    assert check_task(root) == []
    methods = {op["name"]: op["method"]
               for unit in mcp_project.inspect_project(root, include_routes=True)["units"]
               for op in unit["operations"]}
    assert methods == {"greet": "GET", "plain": "GET", "search": "QUERY"}
    # Two QUERY routes on one path still overlap. A list is a body as well.
    path.write_text(source + BODY_QUERIES + """
    @query(public=True, path="/item")
    def again(self, names: list[str]) -> str:
        return names[0]
""", encoding="utf-8")
    assert check_task(root) == ["G212"]
