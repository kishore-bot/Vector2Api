from dataclasses import dataclass
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from vector2 import Access, App, Caller, Can, Reply as HttpReply, Request, Role, query, raw, unit
from vector2.api.openapi import openapi
from vector2.cli.fuzz import _failure, cases, check_app
from vector2.testing import Reply, TestApp, expect, scenario
from vector2.web.uploads import boundary_of, read_multipart


@dataclass
class Message:
    text: str


@unit(path="/")
class Echo:
    @query(public=True, path="/number")
    def number(self, n: int) -> int:
        return n

    @query(public=True, path="/echo")
    async def echo(self, body: Message) -> Message:
        return body


@scenario
async def test_problem_details_are_opt_in_and_advertised():
    for setting in ("vector", "problem"):
        app = App(Echo, config={"server": {"errors": setting}})
        async with TestApp(app) as client:
            assert (await client.request("GET", "/number?n=3")).json == 3
            reply = await client.request("GET", "/number?n=bad")
        expect(reply).failure(400, "E_VALIDATION")
        error = openapi(app)["paths"]["/number"]["get"]["responses"]["400"]["content"]
        headers = dict(reply.headers)
        if setting == "problem":
            assert set(error) == {"application/problem+json"}
            assert headers["content-type"] == "application/problem+json"
            assert reply.json["type"] == "about:blank"
            assert reply.json["title"] == "Bad Request"
            assert reply.json["status"] == 400
            assert reply.json["fields"][0]["field"] == "n"
        else:
            assert set(error) == {"application/json"}
            assert headers["content-type"] == "application/json"
            assert set(reply.json) == {"error"}


@scenario
async def test_openapi_generator_replays_and_checks_a_running_app():
    app = App(Echo, config={"server": {"errors": "problem"}})
    document = openapi(app)
    made = list(cases(document, 7))
    assert made == list(cases(document, 7))
    assert len(made) == 5
    assert any(case.malformed for case in made)
    assert await check_app(app, 7) == 0
    # A quota comes before the body, so malformed JSON may get its 429.
    broken = next(case for case in made if case.malformed)
    limited = Reply(429, b"{}", (("content-type", "text/plain"),))
    broken.spec["responses"]["429"] = {"content": {"text/plain": {}}}
    assert _failure(broken, limited, document) is None
    assert "malformed" in _failure(broken, Reply(200, b"{}"), document)
    assert "secret" not in repr(Reply(200, b"", (("set-cookie", "secret"),)))


def test_openapi_contract_reports_each_failure_without_echoing_values():
    document = openapi(App(Echo))
    case = next(case for case in cases(document, 7) if case.path.startswith("/number"))
    assert _failure(case, Reply(500, b"secret"), document) == "HTTP 500 is a server error"
    assert _failure(case, Reply(418, b"secret"), document) == "HTTP 418 is absent from OpenAPI"
    reply = Reply(200, b'"secret"', (("content-type", "application/json"),))
    assert _failure(case, reply, document) == "body does not match OpenAPI"


@scenario
async def test_one_multipart_request_carries_file_and_json_metadata():
    @unit(path="/")
    class Attachments:
        @raw("POST", "/attachments", public=True)
        def add(self, request: Request) -> HttpReply:
            boundary = boundary_of(request.header("content-type"))
            with TemporaryDirectory() as directory:
                parsed = read_multipart([request.body], boundary, Path(directory))
                metadata = json.loads(parsed.values["metadata"])
                item, = parsed.files
                assert item.path.read_bytes() == b"hello"
            return HttpReply.json({"title": metadata["title"], "bytes": item.size})

    body = (
        b'--file-and-json\r\nContent-Disposition: form-data; name="metadata"\r\n'
        b'Content-Type: application/json\r\n\r\n{"title":"Attachment"}\r\n'
        b'--file-and-json\r\nContent-Disposition: form-data; name="file"; filename="note.txt"\r\n'
        b'Content-Type: text/plain\r\n\r\nhello\r\n--file-and-json--\r\n'
    )
    async with TestApp(App(Attachments)) as client:
        reply = await client.request(
            "POST", "/attachments",
            headers=[("content-type", "multipart/form-data; boundary=file-and-json")],
            body=body,
        )
    assert reply.status == 200
    assert reply.json == {"title": "Attachment", "bytes": 5}


async def test_a_role_in_the_token_opens_its_routes(capsys):
    class FuzzCan(Can):
        READ = "fuzz:read"

    class FuzzReader(Role):
        can = FuzzCan.READ

    @unit
    class Reports:
        @query(path="/", allow=FuzzCan.READ)
        def all(self) -> list[int]:
            return [1]

    for role, code, line in (("fuzz-reader", 0, "0 without a dev caller"), ("nobody", 1, "0 checked")):
        app = App(Reports, provide=[Access(roles=[FuzzReader])], tokens={"t": Caller("acme", "ann", (role,))})
        assert await check_app(app, 7) == code
        assert line in capsys.readouterr().out
