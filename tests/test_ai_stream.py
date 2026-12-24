"""P49 streaming: gateway settlement and cancellation, provider SSE parsing, AG-UI text events.

Fake streams and a local fake TLS server only. No real provider is called."""

import asyncio
from contextlib import suppress
import json
import ssl

import pytest

from test_ai_gateway import ALICE, identity
from test_ai_ledger import migrate, rows
from vector2.ai.gateway import AI, Delta, Llm, Message, Rejected, StreamEnd
from vector2.ai.ledger import Ledger, Quota, QuotaExceeded, Usage
from vector2.ai.providers import Anthropic, Gemini, OpenAI
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.core.errors import DeadlineExceeded, Invalid, Unavailable
from vector2.data.db import open_db
from vector2.protocols import agui
from vector2.runtime.flow import Flow


class Stream:
    """Scripted stream provider. Each script is a list of events, exceptions or coroutine steps."""

    name = "fake"

    def __init__(self, *scripts):
        self.scripts = list(scripts)
        self.keys, self.closed = [], 0

    def stream(self, model, messages, limit, key):
        self.keys.append(key)
        return self._play(self.scripts.pop(0))

    async def _play(self, script):
        try:
            for item in script:
                if isinstance(item, BaseException):
                    raise item
                if callable(item):
                    await item()
                    continue
                yield item
        finally:
            self.closed += 1

    async def chat(self, model, messages, limit, key):
        raise Rejected

    async def embed(self, model, texts, key):
        raise Rejected


def llm(provider, name="test-model", **prices):
    return Llm(provider, name, max_input=128, max_output=16, input_price=2, output_price=2, **prices)


def msgs():
    return (Message("user", "fixture prompt"),)


async def collect(stream):
    return [piece async for piece in stream]


async def test_stream_yields_text_and_settles_the_reported_usage(database):
    fake = Stream([Delta("Hel"), Delta("lo"), StreamEnd(Usage(input=6, output=2))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        text = await identity(ALICE, lambda: collect(ai.stream(llm(fake), msgs(), key="one")))
        assert "".join(text) == "Hello" and fake.closed == 1
        assert await rows(db, "SELECT status, input_tokens, output_tokens FROM vector2_ai.calls") == [
            {"status": "succeeded", "input_tokens": 6, "output_tokens": 2}]


async def test_stream_runs_inside_a_flow_for_a_stream_method(database):
    fake = Stream([Delta("a"), Delta("b"), StreamEnd(Usage(input=1, output=1))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        pieces = await identity(ALICE, lambda: Flow(lambda: ai.stream(llm(fake), msgs(), key="flow")).collect())
        assert pieces == ["a", "b"]


async def test_client_disconnect_closes_the_provider_and_settles_uncertain(database):
    fake = Stream([Delta("first"), Delta("never"), StreamEnd(Usage(input=1, output=1))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())

        async def leave():
            source = ai.stream(llm(fake), msgs(), key="leave")
            assert await anext(source) == "first"
            await source.aclose()

        await identity(ALICE, leave)
        assert fake.closed == 1
        assert await rows(db, "SELECT status FROM vector2_ai.calls") == [{"status": "uncertain"}]


async def test_deadline_mid_stream_stops_the_call_and_settles_uncertain(database):
    async def slow():
        await asyncio.sleep(2)

    fake = Stream([Delta("partial"), slow, StreamEnd(Usage(input=1, output=1))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota(), timeout="300ms")
        with pytest.raises(DeadlineExceeded):
            await identity(ALICE, lambda: collect(ai.stream(llm(fake), msgs(), key="slow")))
        assert fake.closed == 1
        assert await rows(db, "SELECT status FROM vector2_ai.calls") == [{"status": "uncertain"}]


async def test_oversized_stream_is_refused_and_closed(database):
    big = "x" * 200_000
    fake = Stream([Delta(big), Delta(big), StreamEnd(Usage(input=1, output=1))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        with pytest.raises(Invalid):
            await identity(ALICE, lambda: collect(ai.stream(llm(fake), msgs(), key="big")))
        assert fake.closed == 1
        assert await rows(db, "SELECT status FROM vector2_ai.calls") == [{"status": "uncertain"}]


async def test_broken_event_is_an_unavailable_error_without_text_leaking(database):
    fake = Stream([Delta("ok"), {"raw": "not an event"}])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        with pytest.raises(Unavailable) as found:
            await identity(ALICE, lambda: collect(ai.stream(llm(fake), msgs(), key="broken")))
        assert "not an event" not in str(found.value)
        assert await rows(db, "SELECT status FROM vector2_ai.calls") == [{"status": "uncertain"}]


async def test_provider_error_mid_stream_is_not_retried_or_sent_to_fallback(database):
    primary = Stream([Delta("half"), RuntimeError("socket reset with secret text")])
    backup = Stream([Delta("should not run"), StreamEnd(None)])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        with pytest.raises(Unavailable) as found:
            await identity(ALICE, lambda: collect(ai.stream(
                llm(primary), msgs(), key="midway", fallback=llm(backup, "backup"))))
        assert "secret text" not in str(found.value)
        assert backup.keys == []


async def test_fallback_is_used_only_when_the_first_event_is_refused(database):
    primary = Stream([Rejected()])
    backup = Stream([Delta("from backup"), StreamEnd(None)])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        text = await identity(ALICE, lambda: collect(ai.stream(
            llm(primary), msgs(), key="refused", fallback=llm(backup, "backup"))))
        assert text == ["from backup"] and len(backup.keys) == 1
        assert await rows(db, "SELECT status FROM vector2_ai.calls ORDER BY admitted_at") == [
            {"status": "failed"}, {"status": "succeeded"}]


async def test_parallel_streams_cannot_exceed_the_user_quota(database):
    gate = asyncio.Event()

    async def hold():
        await gate.wait()

    fake = Stream([Delta("one"), hold, StreamEnd(Usage(input=1, output=1))],
                  [Delta("two"), StreamEnd(Usage(input=1, output=1))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(parallel=8), user=Quota(parallel=1))

        async def race():
            first = ai.stream(llm(fake), msgs(), key="first")
            assert await anext(first) == "one"
            second = ai.stream(llm(fake), msgs(), key="second")
            with pytest.raises(QuotaExceeded):
                await anext(second)
            gate.set()
            await collect(first)

        await identity(ALICE, race)


async def test_text_events_show_the_stream_and_close_it_on_disconnect(database):
    fake = Stream([Delta("Hi "), Delta("there"), StreamEnd(Usage(input=1, output=1))],
                  [Delta("a"), Delta("b"), StreamEnd(Usage(input=1, output=1))])
    async with open_db(Config({"database": database}).database) as db:
        await migrate(db)
        ai = AI(Ledger(db), tenant=Quota(), user=Quota())
        events = await identity(ALICE, lambda: collect(agui.text_events(
            ai.stream(llm(fake), msgs(), key="ui"), thread_id="t", run_id="r")))
        assert [event["type"] for event in events] == [
            "RUN_STARTED", "TEXT_MESSAGE_START", "TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_CONTENT",
            "TEXT_MESSAGE_END", "RUN_FINISHED"]
        assert "".join(event["delta"] for event in events if event["type"] == "TEXT_MESSAGE_CONTENT") == "Hi there"

        async def leave():
            source = agui.text_events(ai.stream(llm(fake), msgs(), key="ui-leave"))
            for _ in range(3):  # RUN_STARTED, TEXT_MESSAGE_START and the first content event
                await anext(source)
            await source.aclose()

        await identity(ALICE, leave)
        assert fake.closed == 2


# Local fake server: real HTTP parsing and real SSE framing through the provider adapters.

async def serve(tls, body: bytes, seen: list, *, status: bytes = b"200 OK"):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls.cert, tls.key)

    async def wire(reader, writer):
        try:
            header = await reader.readuntil(b"\r\n\r\n")
            lines = header.split(b"\r\n")
            fields = dict(line.split(b": ", 1) for line in lines[1:] if b": " in line)
            request = await reader.readexactly(int(fields.get(b"Content-Length", b"0")))
            seen.append((lines[0], {k.lower(): v for k, v in fields.items()}, json.loads(request or b"{}")))
            writer.write(b"HTTP/1.1 " + status + b"\r\nContent-Type: text/event-stream\r\nContent-Length: "
                         + str(len(body)).encode() + b"\r\n\r\n" + body)
            await writer.drain()
        finally:
            writer.close()
            with suppress(Exception):
                await writer.wait_closed()

    return await asyncio.start_server(wire, "127.0.0.1", 0, ssl=context)


def sse(*events) -> bytes:
    return "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()


async def drain(stream):
    return await collect(stream)


async def test_openai_stream_parses_text_usage_and_end_marker(tls):
    pytest.importorskip("httpx")
    body = sse({"choices": [{"index": 0, "delta": {"content": "Hel"}}]},
               {"choices": [{"index": 0, "delta": {"content": "lo"}}]},
               {"choices": [], "usage": {"prompt_tokens": 4, "completion_tokens": 2,
                                         "prompt_tokens_details": {"cached_tokens": 1}}}) + b"data: [DONE]\n\n"
    seen = []
    async with await serve(tls, body, seen) as server:
        provider = OpenAI(Secret("fixture-key"), base=f"https://localhost:{server.sockets[0].getsockname()[1]}/v1",
                          ca=tls.cert)
        pieces = await drain(provider.stream("demo", msgs(), 8, "one"))
    assert [p.text for p in pieces[:2]] == ["Hel", "lo"]
    assert pieces[2] == StreamEnd(Usage(input=4, output=2, cached=1))
    line, headers, sent = seen[0]
    assert line == b"POST /v1/chat/completions HTTP/1.1" and sent["stream_options"] == {"include_usage": True}
    assert headers[b"authorization"] == b"Bearer fixture-key" and sent["stream"] is True


async def test_openai_stream_without_end_marker_or_with_error_is_refused(tls):
    pytest.importorskip("httpx")
    cases = [sse({"choices": [{"index": 0, "delta": {"content": "cut"}}]}),
             sse({"error": {"message": "upstream overloaded"}}) + b"data: [DONE]\n\n"]
    for body in cases:
        async with await serve(tls, body, []) as server:
            provider = OpenAI(None, base=f"https://localhost:{server.sockets[0].getsockname()[1]}/v1", ca=tls.cert)
            with pytest.raises(Unavailable) as found:
                await drain(provider.stream("demo", msgs(), 8, "bad"))
        assert "overloaded" not in str(found.value)


async def test_anthropic_stream_counts_cache_and_needs_message_stop(tls):
    pytest.importorskip("httpx")
    start = {"type": "message_start", "message": {"usage": {
        "input_tokens": 4, "output_tokens": 1, "cache_read_input_tokens": 2, "cache_creation_input_tokens": 3}}}
    body = sse(start, {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hi"}},
               {"type": "message_delta", "usage": {"output_tokens": 5}}, {"type": "message_stop"})
    async with await serve(tls, body, []) as server:
        provider = Anthropic(Secret("fixture-key"), ca=tls.cert)
        provider._base = f"https://localhost:{server.sockets[0].getsockname()[1]}/v1"
        pieces = await drain(provider.stream("demo", msgs(), 8, "anth"))
    assert pieces[0] == Delta("Hi")
    assert pieces[1] == StreamEnd(Usage(input=9, output=5, cached=2, written=3))
    missing = sse(start, {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}})
    async with await serve(tls, missing, []) as server:
        provider = Anthropic(Secret("fixture-key"), ca=tls.cert)
        provider._base = f"https://localhost:{server.sockets[0].getsockname()[1]}/v1"
        with pytest.raises(Unavailable):
            await drain(provider.stream("demo", msgs(), 8, "anth-cut"))


async def test_gemini_stream_reads_sse_text_and_last_usage(tls):
    pytest.importorskip("httpx")
    body = sse({"candidates": [{"content": {"parts": [{"thought": True, "text": "private"}, {"text": "Yo"}]}}],
                "usageMetadata": {"promptTokenCount": 4}},
               {"candidates": [{"content": {"parts": [{"text": "!"}]}}],
                "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 3, "thoughtsTokenCount": 2}})
    seen = []
    async with await serve(tls, body, seen) as server:
        provider = Gemini(Secret("fixture-key"), ca=tls.cert)
        provider._base = f"https://localhost:{server.sockets[0].getsockname()[1]}/v1beta"
        pieces = await drain(provider.stream("demo-model", msgs(), 8, "gem"))
    assert [p.text for p in pieces[:2]] == ["Yo", "!"]
    assert pieces[2] == StreamEnd(Usage(input=4, output=5, reasoning=2))
    assert seen[0][0] == b"POST /v1beta/models/demo-model:streamGenerateContent?alt=sse HTTP/1.1"
    assert seen[0][1][b"x-goog-api-key"] == b"fixture-key"


async def test_oversized_sse_stream_is_refused(tls):
    pytest.importorskip("httpx")
    body = b"data: " + b'{"choices":[{"delta":{"content":"' + b"x" * (2 * 1024 * 1024) + b'"}}]}\n\n'
    async with await serve(tls, body, []) as server:
        provider = OpenAI(None, base=f"https://localhost:{server.sockets[0].getsockname()[1]}/v1", ca=tls.cert)
        with pytest.raises(Unavailable):
            await drain(provider.stream("demo", msgs(), 8, "huge"))


async def test_text_events_never_show_an_internal_error():
    async def broken():
        yield "Hi"
        raise RuntimeError("internal host db-7")

    async def known():
        raise Unavailable("Try again later.")
        yield ""

    hidden = await collect(agui.text_events(broken()))
    shown = await collect(agui.text_events(known()))
    assert hidden[-1]["type"] == "RUN_ERROR" and hidden[-1]["message"] == "The model stream failed."
    assert shown[-1]["message"] == "Try again later."
