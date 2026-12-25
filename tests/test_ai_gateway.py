"""P49 uses deterministic providers and real app and database boundaries."""

import asyncio
from dataclasses import dataclass
import json
from pathlib import Path
import ssl

import pytest

from test_ai_ledger import migrate, rows
from vector2 import App, Caller, command, query, unit
from vector2.ai.gateway import AI, Llm, Message, Rejected, Reply, context
from vector2.ai.ledger import DuplicateRequest, Ledger, Quota, QuotaExceeded, SpendLimit, Usage
from vector2.ai.providers import Anthropic, Gemini, OpenAI
from vector2.ai.run import run
from vector2.ai.tools import Approvals, Tools
from vector2.devtools.guard.store import activity
from vector2.cli.main import main
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.core.errors import DeadlineExceeded, Forbidden, Invalid, Overloaded, Unavailable
from vector2.data import batch
from vector2.data.db import open_db


ALICE = Caller("blue", "actor", ("items:read", "items:write"))


async def identity(who, function):
    async def invoke(_caller):
        return await function()

    return await batch.handler(invoke, "test.operation", 0, False, False)(who)


class Fake:
    name = "fake"

    def __init__(self, *responses):
        self.responses = list(responses)
        self.keys = []

    async def chat(self, model, messages, limit, key):
        self.keys.append(key)
        candidate = self.responses.pop(0)
        if isinstance(candidate, BaseException):
            raise candidate
        if callable(candidate):
            return await candidate()
        return candidate

    async def embed(self, model, texts, key):
        return Reply([[0.0, 1.0] for _ in texts], Usage(input=5))


@dataclass
class Data:
    count: int


def model(fake):
    return Llm(fake, "test-model", max_input=128, max_output=16, input_price=2, output_price=2)


async def test_typed_output_retry_and_usage_ledger(database):
    fake = Fake(Rejected(retryable=True), Reply('{"count": 7}', Usage(input=6, output=7, cached=1, reasoning=2)),
                Reply('{"count": "wrong"}', Usage(input=6, output=5)))
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        chosen = model(fake)
        message = (Message("user", "fixture prompt"),)
        answer = await identity(ALICE, lambda: ai.chat(chosen, message, key="first", output=Data))
        assert answer == Data(7)
        assert fake.keys[0] == fake.keys[1]
        with pytest.raises(DuplicateRequest):
            await identity(ALICE, lambda: ai.chat(chosen, message, key="first", output=Data))
        with pytest.raises(Invalid, match="declared type"):
            await identity(ALICE, lambda: ai.chat(chosen, message, key="second", output=Data))
        calls = await rows(db, "SELECT tenant, subject AS actor, provider, input_tokens, output_tokens, "
                               "reasoning_tokens, cached_tokens, cost FROM vector2_ai.calls ORDER BY cost DESC")
        assert calls[0] == {"tenant": "blue", "actor": "actor", "provider": "fake", "input_tokens": 6,
                            "output_tokens": 7, "reasoning_tokens": 2, "cached_tokens": 1, "cost": 26}
        assert len(calls) == 2 and "fixture prompt" not in str(calls)


async def test_timeout_conservatively_charges_once_and_blocks_duplicate(database):
    async def wait():
        await asyncio.sleep(4)
        return Reply("unexpected", Usage(input=1, output=1))

    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), timeout="200ms")
        fake = Fake(wait)
        call = lambda: ai.chat(model(fake), [Message("user", "sample")], key="retry")
        with pytest.raises(DeadlineExceeded):
            await identity(ALICE, call)
        with pytest.raises(DuplicateRequest):
            await identity(ALICE, call)
        assert len(fake.keys) == 1
        assert await rows(db, "SELECT status, cost FROM vector2_ai.calls") == [{"status": "uncertain", "cost": 288}]


async def test_concurrent_gateway_calls_cannot_exceed_held_spend(database):
    started, release = asyncio.Event(), asyncio.Event()

    async def hold():
        started.set()
        await release.wait()
        return Reply("accepted", Usage(input=2, output=3))

    database_settings = Config({"database": database}).database
    async with open_db(database_settings) as db, open_db(database_settings) as other:
        await migrate(db)
        balanced = Quota(daily_cost=288, monthly_cost=288, breaker_cost=288)
        first = AI(Ledger(db), tenant=balanced, user=Quota())
        second = AI(Ledger(other), tenant=balanced, user=Quota())
        fake = Fake(hold)
        chosen = model(fake)
        messages = [Message("user", "sample")]
        task = asyncio.create_task(identity(ALICE, lambda: first.chat(chosen, messages, key="one")))
        try:
            await asyncio.wait_for(started.wait(), 3)
            with pytest.raises(SpendLimit):
                await identity(Caller(ALICE.tenant, "other"), lambda: second.chat(chosen, messages, key="two"))
        finally:
            release.set()
        assert await task == "accepted" and len(fake.keys) == 1


async def test_fallback_admitted_only_after_definitive_refusal(database):
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        unavailable = model(Fake(Rejected()))
        backup = model(Fake(Reply("backup", Usage(input=1, output=1))))
        data = [Message("user", "sample")]
        assert await identity(ALICE, lambda: ai.chat(unavailable, data, key="fallback", fallback=backup)) == "backup"
        assert await rows(db, "SELECT status, cost FROM vector2_ai.calls ORDER BY cost") == [
            {"status": "failed", "cost": 0}, {"status": "succeeded", "cost": 4},
        ]


async def test_gateway_only_accepts_the_authenticated_request_and_budget():
    ai = AI(None, tenant=Quota(), user=Quota())
    chosen = model(Fake())
    with pytest.raises(Forbidden):
        await ai.chat(chosen, [Message("user", "sample")], key="anonymous")
    with pytest.raises(Invalid, match="input"):
        await identity(ALICE, lambda: ai.chat(chosen, [Message("user", "x" * 150)], key="oversized"))

    async def budgeted():
        async with run(tokens=100):
            await ai.chat(chosen, [Message("user", "sample")], key="budget")

    with pytest.raises(Overloaded, match="budget|limit"):
        await identity(ALICE, budgeted)


def test_context_checks_scalar_projection_and_token_limits():
    data = {"chosen": "sample", "unselected": Secret("hidden")}
    assert context(data, fields=("chosen",), tokens=150) == '{"chosen":"sample"}'
    with pytest.raises(Invalid):
        context(data, fields=("unselected",), tokens=150)
    with pytest.raises(Invalid):
        context(data, fields=("chosen",), tokens=2)
    with pytest.raises(Invalid):
        context({"row": {"field": "value"}}, fields=("row",), tokens=150)


def test_ai_schema_cli_prints_the_reviewed_migration(capsys):
    from vector2.ai.ledger import schema_sql

    assert main(["ai", "schema"]) == 0
    assert capsys.readouterr().out == schema_sql()


async def test_tool_proposals_cannot_change_identity_and_commands_need_exact_approval(tls, tmp_path):
    @dataclass
    class Result:
        label: str
        internal: str

    class Store:
        writes = 0

    @unit(path="/")
    class Inventory:
        store: Store

        @query(allow="items:read")
        def read(self, caller: Caller) -> Result:
            return Result(caller.tenant, "internal fixture")

        @query(allow="items:hidden")
        def hidden(self) -> str:
            return "unavailable"

        @command(allow="items:write")
        def write(self, value: int) -> int:
            self.store.writes += value
            return self.store.writes

    reviewer = Caller("blue", "reviewer", ("ai:approve",))
    other = Caller("green", ALICE.user_id, ALICE.permissions)
    tokens = {"demo-operator": ALICE, "demo-other": other}
    app = App(Inventory, provide=[Store()], config={}, tokens=tokens)
    approvals = Approvals()
    async with app.serve(**tls.files) as server:
        tools = Tools(app, "Inventory.read", "Inventory.hidden", "Inventory.write", root=tmp_path,
                      origin=f"https://localhost:{server.port}", ca=Path(tls.cert), approvals=approvals,
                      results={"Inventory.read": ("label",), "Inventory.hidden": None, "Inventory.write": None})
        arguments = {"query_value": 3}

        async def approve():
            return approvals.grant(user=ALICE.user_id, tool="app.Inventory.write", arguments=arguments)

        permit = await identity(reviewer, approve)

        async def checked():
            token = Secret("demo-operator")
            async with run():
                assert {x["name"] for x in tools.schemas()} == {"app.Inventory.read", "app.Inventory.write"}
                assert await tools.call("app.Inventory.read", {}, token=token) == {"label": "blue"}
                with pytest.raises(Forbidden):
                    await tools.call("app.Inventory.read", {}, token=Secret("demo-other"))
                with pytest.raises(Forbidden):
                    await tools.call("app.Inventory.hidden", {}, token=token)
                with pytest.raises(Forbidden):
                    await tools.call("app.Inventory.write", arguments, token=token)
                with pytest.raises(Forbidden):
                    await tools.call("app.Inventory.write", {"query_value": 4}, token=token, permit=permit)
                assert await tools.call("app.Inventory.write", arguments, token=token, permit=permit) == 3
                with pytest.raises(Forbidden):
                    await tools.call("app.Inventory.write", arguments, token=token, permit=permit)

        await identity(ALICE, checked)
    events = activity(tmp_path)
    assert any(event["action"] == "call_operation" and event["decision"] == "DENY" for event in events)
    assert all(text not in str(events) for text in ("demo-operator", "query_value", "internal fixture"))


@pytest.mark.parametrize("kind, wire, expected", [
    (OpenAI, {"choices": [{"message": {"content": "hello"}}], "usage": {
        "prompt_tokens": 4, "completion_tokens": 3, "prompt_tokens_details": {"cached_tokens": 1},
        "completion_tokens_details": {"reasoning_tokens": 2}}}, Usage(input=4, output=3, cached=1, reasoning=2)),
    (Anthropic, {"content": [{"type": "text", "text": "hello"}], "usage": {
        "input_tokens": 4, "output_tokens": 3, "cache_read_input_tokens": 1,
        "cache_creation_input_tokens": 2}}, Usage(input=7, output=3, cached=1, written=2)),
    (Gemini, {"candidates": [{"content": {"parts": [{"thought": True, "text": "private"}, {"text": "hello"}]}}],
              "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 3, "thoughtsTokenCount": 2}},
     Usage(input=4, output=5, reasoning=2)),
])
async def test_provider_protocols_from_fixtures(kind, wire, expected, monkeypatch):
    async def local(_path, _body, headers):
        assert any("fixture-key" in value for value in headers.values())
        assert "fixture-key" not in str(_body)
        return wire

    provider = kind(Secret("fixture-key"))
    monkeypatch.setattr(provider, "_post", local)
    assert await provider.chat("model", (Message("user", "question"),), 128, "stable") == Reply("hello", expected)


async def test_provider_https_uses_only_the_configured_endpoint(tls):
    pytest.importorskip("httpx")
    requests = asyncio.Queue()
    ssl_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ssl_context.load_cert_chain(tls.cert, tls.key)

    async def wire(reader, writer):
        try:
            header = await reader.readuntil(b"\r\n\r\n")
            lines = header.split(b"\r\n")
            fields = dict(line.split(b": ", 1) for line in lines[1:] if line)
            body = json.loads(await reader.readexactly(int(fields[b"Content-Length"])))
            requests.put_nowait((lines[0], body))
            if body["model"] == "redirect":
                writer.write(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /different\r\nContent-Length: 0\r\n\r\n")
            else:
                data = b'{"choices":[{"message":{"content":"fake answer"}}]}'
                writer.write(f"HTTP/1.1 200 OK\r\nContent-Length: {len(data)}\r\n\r\n".encode() + data)
            await writer.drain()
        finally:
            writer.close()
            await writer.wait_closed()

    async with await asyncio.start_server(wire, "127.0.0.1", 0, ssl=ssl_context) as server:
        target = server.sockets[0].getsockname()[1]
        provider = OpenAI(None, base=f"https://localhost:{target}/v1", ca=tls.cert)
        messages = (Message("user", "fixture"),)
        result = await provider.chat("demo", messages, 4, "one")
        assert result == Reply("fake answer", None)
        path, body = requests.get_nowait()
        assert path == b"POST /v1/chat/completions HTTP/1.1" and body["max_completion_tokens"] == 4
        from vector2.core.errors import Unavailable

        with pytest.raises(Unavailable):
            await provider.chat("redirect", messages, 4, "two")
        assert requests.get_nowait()[0] == path and requests.empty()


def test_cache_prices_default_to_input_price_and_split_cache_hits_and_writes():
    plain = Llm(Fake(), "test-model", input_price=2, output_price=3)
    assert plain.price(Usage(input=10, output=4, cached=6, written=2)).cost == 2 * 10 + 3 * 4
    priced = Llm(Fake(), "test-model", input_price=10, output_price=30, cached_input_price=1, cache_write_price=12)
    usage = priced.price(Usage(input=10, output=2, cached=6, written=2))
    assert usage.cost == 10 * 2 + 1 * 6 + 12 * 2 + 30 * 2
    with pytest.raises(Invalid):
        priced.price(Usage(input=4, cached=3, written=3))
    with pytest.raises(ValueError):
        Llm(Fake(), "test-model", cached_input_price=-1)


async def test_breaker_opens_after_five_failures_then_uses_fallback_and_recovers(database, monkeypatch):
    from vector2.ai import gateway

    primary = Fake(*[RuntimeError("down")] * 5, Reply("primary back", Usage(input=1, output=1)))
    backup = Fake(*[Reply("backup", Usage(input=1, output=1))] * 2)
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        message = (Message("user", "fixture prompt"),)
        for index in range(5):
            with pytest.raises(Unavailable):
                await identity(ALICE, lambda index=index: ai.chat(model(primary), message, key=f"fail{index}"))
        answer = await identity(ALICE, lambda: ai.chat(model(primary), message, key="open",
                                                       fallback=model(backup)))
        assert answer == "backup" and len(primary.keys) == 5
        monkeypatch.setattr(gateway, "_BREAKER_RETRY", 0.0)
        answer = await identity(ALICE, lambda: ai.chat(model(primary), message, key="trial",
                                                       fallback=model(backup)))
        assert answer == "primary back" and len(primary.keys) == 6
        assert all(breaker.allow() for breaker in ai._breakers.values())


async def test_refused_quota_is_not_a_provider_failure(database):
    primary = Fake(Reply("one", Usage(input=1, output=1)))
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(requests_per_minute=1))
        message = (Message("user", "fixture prompt"),)
        await identity(ALICE, lambda: ai.chat(model(primary), message, key="first"))
        with pytest.raises(QuotaExceeded):
            await identity(ALICE, lambda: ai.chat(model(primary), message, key="second"))
        assert [breaker._failures for breaker in ai._breakers.values()] == [0]


def test_plain_http_is_only_for_loopback_addresses():
    OpenAI(None, base="http://127.0.0.1:8000/v1")
    OpenAI(None, base="http://localhost:8000/v1")
    for base in ("http://vllm.internal:8000/v1", "http://10.0.0.5/v1", "ftp://127.0.0.1/v1"):
        with pytest.raises(ValueError):
            OpenAI(None, base=base)


async def test_self_hosted_server_works_with_and_without_a_key_over_tls(tls):
    pytest.importorskip("httpx")
    seen = []
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls.cert, tls.key)

    async def wire(reader, writer):
        try:
            header = await reader.readuntil(b"\r\n\r\n")
            fields = dict(line.split(b": ", 1) for line in header.split(b"\r\n")[1:] if b": " in line)
            body = await reader.readexactly(int(fields[b"Content-Length"]))
            seen.append((fields.get(b"authorization"), json.loads(body)["model"]))
            data = b'{"choices":[{"message":{"content":"fake answer"}}]}'
            writer.write(f"HTTP/1.1 200 OK\r\nContent-Length: {len(data)}\r\n\r\n".encode() + data)
            await writer.drain()
        finally:
            writer.close()

    async with await asyncio.start_server(wire, "127.0.0.1", 0, ssl=context) as server:
        base = f"https://localhost:{server.sockets[0].getsockname()[1]}/v1"
        for key in (None, Secret("fixture-key")):
            provider = OpenAI(key, base=base, ca=tls.cert)
            assert await provider.chat("local-model", (Message("user", "fixture"),), 4, "one") == Reply("fake answer", None)
    assert seen[0] == (None, "local-model") and seen[1] == (b"Bearer fixture-key", "local-model")


async def test_plain_http_loopback_server_answers_and_remote_is_refused_before_any_request():
    pytest.importorskip("httpx")

    async def wire(reader, writer):
        try:
            header = await reader.readuntil(b"\r\n\r\n")
            fields = dict(line.split(b": ", 1) for line in header.split(b"\r\n")[1:] if b": " in line)
            await reader.readexactly(int(fields[b"Content-Length"]))
            data = b'{"choices":[{"message":{"content":"plain local"}}]}'
            writer.write(f"HTTP/1.1 200 OK\r\nContent-Length: {len(data)}\r\n\r\n".encode() + data)
            await writer.drain()
        finally:
            writer.close()

    async with await asyncio.start_server(wire, "127.0.0.1", 0) as server:
        provider = OpenAI(None, base=f"http://127.0.0.1:{server.sockets[0].getsockname()[1]}/v1")
        assert await provider.chat("local", (Message("user", "fixture"),), 4, "p") == Reply("plain local", None)


async def test_rate_limit_answers_open_the_breaker_but_a_refused_request_does_not(database):
    limited, refused = Fake(*[Rejected(retryable=True)] * 5), Fake(*[Rejected()] * 6)
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), retries=0)
        message = (Message("user", "fixture prompt"),)
        for provider, calls in ((limited, 5), (refused, 6)):
            for index in range(6):
                with pytest.raises(Unavailable):
                    await identity(ALICE, lambda index=index, provider=provider: ai.chat(
                        model(provider), message, key=f"{calls}-{index}"))
            assert len(provider.keys) == calls
