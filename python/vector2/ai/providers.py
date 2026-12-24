"""HTTPS adapters for configured model providers. No client is opened until used."""

import ipaddress
import json
import re
import ssl
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from urllib.parse import quote, urlsplit

from vector2.ai.gateway import Delta, Message, Rejected, Reply, StreamEnd, ToolCall, ToolDef, Turn
from vector2.ai.ledger import Usage
from vector2.config.secret import Secret
from vector2.core.errors import Overloaded, Unavailable


_RESPONSE_BYTES = 1024 * 1024
_REQUEST_BYTES = 512 * 1024
_EVENT_BYTES = 64 * 1024
_PARALLEL = 16
_NO_RESPONSE = "The model provider returned no usable response."


def _anthropic_content(message: Message):
    """Plain text, or one text block with an ephemeral cache breakpoint after it."""
    if not message.cache:
        return message.text
    return [{"type": "text", "text": message.text, "cache_control": {"type": "ephemeral"}}]


def _int(values, name, default=None) -> int:
    value = values.get(name, default)
    if type(value) is not int or not 0 <= value <= 2**31 - 1:
        raise ValueError
    return value


def _usage(openai: dict) -> Usage:
    return Usage(input=_int(openai, "prompt_tokens"), output=_int(openai, "completion_tokens", 0),
                 cached=_int(openai.get("prompt_tokens_details") or {}, "cached_tokens", 0),
                 reasoning=_int(openai.get("completion_tokens_details") or {}, "reasoning_tokens", 0))


def _gemini_usage(usage: dict) -> Usage:
    reasoning = _int(usage, "thoughtsTokenCount", 0)
    return Usage(input=_int(usage, "promptTokenCount"), output=_int(usage, "candidatesTokenCount", 0) + reasoning,
                 cached=_int(usage, "cachedContentTokenCount", 0), reasoning=reasoning)


def _json_text(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def _loopback(host: str) -> bool:
    if host == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def _failure(error: Exception) -> Exception:
    """Map transport errors to gateway errors. Messages never carry keys, prompts or bodies."""
    if isinstance(error, (Rejected, Overloaded, Unavailable, TimeoutError)):
        return error
    try:
        import httpx
    except ModuleNotFoundError:
        return Unavailable("Install the agents extra to use a remote model provider.")
    if isinstance(error, httpx.TimeoutException):
        return TimeoutError()
    return Unavailable(_NO_RESPONSE)


class _HttpProvider:
    def __init__(self, key: Secret | None, base: str, *, ca=None):
        url = urlsplit(base)
        if not url.hostname or url.username is not None or url.password is not None or url.query or url.fragment \
                or "\\" in base or len(base) > 512 or not base.isascii() or url.port == 0 \
                or any(ord(char) <= 32 or ord(char) == 127 for char in base):
            raise ValueError("Configure a trusted provider base URL.")
        if url.scheme == "http" and not _loopback(url.hostname):
            raise ValueError("Use HTTPS. Plain HTTP is allowed only for a loopback address.")
        if url.scheme not in ("http", "https"):
            raise ValueError("Use HTTPS. Plain HTTP is allowed only for a loopback address.")
        if key is not None and (type(key) is not Secret or not re.fullmatch(r"[\x21-\x7e]{1,4096}", key.reveal())):
            raise ValueError("Read the provider key as a Secret from Vector's vault.")
        self._key, self._base = key, base.rstrip("/")
        self._tls = ssl.create_default_context(cafile=ca) if ca is not None else True
        self._active = 0

    @asynccontextmanager
    async def _open(self, path, body, headers):
        """Send one POST and yield its response. Read it inside the block; leaving closes the connection."""
        try:
            import httpx
        except ModuleNotFoundError:
            raise Unavailable("Install the agents extra to use a remote model provider.") from None
        payload = json.dumps(body, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8")
        if len(payload) > _REQUEST_BYTES:
            raise ValueError("The model request exceeded the local size limit.")
        if self._active >= _PARALLEL:
            raise Overloaded("The provider has too many calls in this worker.")
        self._active += 1
        try:
            async with httpx.AsyncClient(verify=self._tls, trust_env=False,
                                         follow_redirects=False, timeout=15) as client:
                async with client.stream("POST", self._base + path, content=payload,
                                         headers={"content-type": "application/json", "accept": "application/json",
                                                  "accept-encoding": "identity", **headers}) as response:
                    if response.status_code in {400, 401, 403, 404, 422, 429}:
                        raise Rejected(retryable=response.status_code == 429)
                    if response.status_code != 200 or response.headers.get("content-encoding", "identity") != "identity":
                        raise ValueError
                    yield response
        except Exception as error:  # noqa: BLE001 - mapped to a gateway error below
            raise _failure(error) from None
        finally:
            self._active -= 1

    async def _post(self, path, body, headers):
        async with self._open(path, body, headers) as response:
            raw = bytearray()
            try:
                async for part in response.aiter_raw():
                    if len(raw) + len(part) > _RESPONSE_BYTES:
                        raise ValueError
                    raw.extend(part)
                parsed = json.loads(raw)
                if type(parsed) is not dict:
                    raise ValueError
                return parsed
            except (ValueError, RecursionError) as error:
                raise Unavailable(_NO_RESPONSE) from error

    async def _events(self, path, body, headers) -> AsyncIterator[dict | str]:
        """Yield each JSON object of a server-sent stream, or "done" for the OpenAI end marker.

        The stream is bounded in total bytes and per line. Leaving the loop closes the connection.
        """
        async with self._open(path, body, headers) as response:
            buffer, total = bytearray(), 0
            try:
                async for chunk in response.aiter_raw():
                    total += len(chunk)
                    buffer.extend(chunk)
                    if total > _RESPONSE_BYTES:
                        raise ValueError
                    while (cut := buffer.find(b"\n")) != -1:
                        line = bytes(buffer[:cut]).rstrip(b"\r")
                        del buffer[:cut + 1]
                        event = _sse_event(line)
                        if event is not None:
                            yield event
                            if event == "done":
                                return
                    if len(buffer) > _EVENT_BYTES:
                        raise ValueError
            except (ValueError, RecursionError) as error:
                raise Unavailable(_NO_RESPONSE) from error


def _sse_event(line: bytes):
    """A JSON object from one `data:` line, "done" for `[DONE]`, or None for any other line."""
    if not line.startswith(b"data:"):
        return None
    payload = line[5:].strip()
    if payload == b"[DONE]":
        return "done"
    if not payload or len(payload) > _EVENT_BYTES:
        raise ValueError
    event = json.loads(payload)
    if type(event) is not dict:
        raise ValueError
    return event


class OpenAI(_HttpProvider):
    """Chat Completions and Embeddings on an OpenAI-compatible HTTPS endpoint."""

    name = "openai-compatible"

    def __init__(self, key: Secret | None, *, base="https://api.openai.com/v1", ca=None, legacy_limit=False):
        if key is None and base == "https://api.openai.com/v1":
            raise ValueError("Read the OpenAI key from Vector's vault.")
        super().__init__(key, base, ca=ca)
        self._limit_field = "max_tokens" if legacy_limit else "max_completion_tokens"

    def _headers(self):
        return {} if self._key is None else {"authorization": f"Bearer {self._key.reveal()}"}

    def _messages(self, messages):
        return [{"role": message.role, "content": message.text} for message in messages]

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]:
        """Read one bounded chat response and its reported usage."""
        data = await self._post("/chat/completions", {
            "model": model, self._limit_field: limit, "n": 1, "stream": False, "messages": self._messages(messages),
        }, self._headers())
        return Reply(data["choices"][0]["message"]["content"], _usage(data["usage"]) if "usage" in data else None)

    async def propose(self, model: str, messages: tuple[Message, ...], tools: tuple[ToolDef, ...],
                      limit: int, key: str) -> Reply[Turn]:
        """Chat Completions with function tools. Returns the text and the proposed calls."""
        body = {"model": model, self._limit_field: limit, "n": 1, "stream": False, "messages": self._messages(messages)}
        if tools:
            body["tools"] = [{"type": "function", "function": {"name": tool.name, "description": tool.description,
                                                              "parameters": tool.schema}} for tool in tools]
        data = await self._post("/chat/completions", body, self._headers())
        message = data["choices"][0]["message"]
        calls = tuple(ToolCall(item["id"], item["function"]["name"], item["function"]["arguments"])
                      for item in message.get("tool_calls") or [] if item.get("type") == "function")
        return Reply(Turn(message.get("content") or "", calls), _usage(data["usage"]) if "usage" in data else None)

    async def stream(self, model: str, messages: tuple[Message, ...], limit: int,
                     key: str) -> AsyncIterator[Delta | StreamEnd]:
        """Chat Completions with `stream_options.include_usage`. The usage chunk has empty choices."""
        body = {"model": model, self._limit_field: limit, "stream": True,
                "stream_options": {"include_usage": True}, "messages": self._messages(messages)}
        usage, done = None, False
        async for event in self._events("/chat/completions", body, self._headers()):
            if event == "done":
                done = True
                break
            if "error" in event:
                raise Unavailable("The model provider reported an error during the stream.")
            if event.get("usage") is not None:
                usage = _usage(event["usage"])
            for choice in event.get("choices") or []:
                content = (choice.get("delta") or {}).get("content")
                if content is not None:
                    if type(content) is not str:
                        raise Unavailable(_NO_RESPONSE)
                    if content:
                        yield Delta(content)
        if not done:
            raise Unavailable("The model stream ended before its end marker.")
        yield StreamEnd(usage)

    async def embed(self, model: str, texts: tuple[str, ...], key: str) -> Reply[list[list[float]]]:
        """Return embeddings in input order and preserve reported usage."""
        data = await self._post("/embeddings", {"model": model, "input": texts, "encoding_format": "float"}, self._headers())
        ordered = sorted(data["data"], key=lambda item: item["index"])
        if [item["index"] for item in ordered] != list(range(len(texts))):
            raise ValueError("The embedding provider returned invalid indexes.")
        return Reply([item["embedding"] for item in ordered], _usage(data["usage"]) if "usage" in data else None)


class Anthropic(_HttpProvider):
    """Anthropic Messages with API version 2023-06-01."""

    name = "anthropic"

    def __init__(self, key: Secret, *, ca=None):
        if key is None:
            raise ValueError("Read the Anthropic key from Vector's vault.")
        super().__init__(key, "https://api.anthropic.com/v1", ca=ca)

    def _body(self, model, messages, limit):
        system = [item.text for item in messages if item.role == "system"]
        body = {"model": model, "max_tokens": limit,
                "messages": [{"role": item.role, "content": _anthropic_content(item)}
                             for item in messages if item.role != "system"]}
        if system:
            body["system"] = "\n".join(system)
        return body

    def _headers(self):
        return {"x-api-key": self._key.reveal(), "anthropic-version": "2023-06-01"}

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]:
        """Read one Anthropic text response with cache-aware input counts."""
        result = await self._post("/messages", self._body(model, messages, limit), self._headers())
        usage, cached, written = self._counts(result["usage"])
        return Reply("".join(block["text"] for block in result["content"] if block["type"] == "text"),
                     Usage(input=usage[0], output=usage[1], cached=cached, written=written))

    def _counts(self, usage):
        cached = _int(usage, "cache_read_input_tokens", 0)
        written = _int(usage, "cache_creation_input_tokens", 0)
        return (_int(usage, "input_tokens") + cached + written, _int(usage, "output_tokens")), cached, written

    async def propose(self, model: str, messages: tuple[Message, ...], tools: tuple[ToolDef, ...],
                      limit: int, key: str) -> Reply[Turn]:
        """Messages with tools. Returns text blocks and tool_use blocks, whose input is an object."""
        body = self._body(model, messages, limit)
        if tools:
            body["tools"] = [{"name": tool.name, "description": tool.description, "input_schema": tool.schema}
                             for tool in tools]
        result = await self._post("/messages", body, self._headers())
        blocks = result["content"]
        text = "".join(block["text"] for block in blocks if block["type"] == "text")
        calls = tuple(ToolCall(block["id"], block["name"], _json_text(block["input"]))
                      for block in blocks if block["type"] == "tool_use")
        (total, output), cached, written = self._counts(result["usage"])
        return Reply(Turn(text, calls), Usage(input=total, output=output, cached=cached, written=written))

    async def stream(self, model: str, messages: tuple[Message, ...], limit: int,
                     key: str) -> AsyncIterator[Delta | StreamEnd]:
        """Messages with `stream: true`. Input counts come from message_start, output from message_delta."""
        body = {**self._body(model, messages, limit), "stream": True}
        total, output, cached, written, finished = 0, 0, 0, 0, False
        async for event in self._events("/messages", body, self._headers()):
            kind = event.get("type")
            if kind == "message_start":
                (total, output), cached, written = self._counts(event["message"]["usage"])
            elif kind == "content_block_delta":
                delta = event["delta"]
                if delta.get("type") == "text_delta":
                    if type(delta.get("text")) is not str:
                        raise Unavailable(_NO_RESPONSE)
                    yield Delta(delta["text"])
            elif kind == "message_delta":
                output = _int(event["usage"], "output_tokens", output)
            elif kind == "message_stop":
                finished = True
                break
            elif kind == "error":
                raise Unavailable("The model provider reported an error during the stream.")
        if not finished:
            raise Unavailable("The model stream ended before message_stop.")
        yield StreamEnd(Usage(input=total, output=output, cached=cached, written=written))

    async def embed(self, model: str, texts: tuple[str, ...], key: str) -> Reply[list[list[float]]]:
        """Report that Anthropic does not implement the embedding interface."""
        raise Rejected


class Gemini(_HttpProvider):
    """Google Gemini text generation and embedding APIs, v1beta."""

    name = "gemini"

    def __init__(self, key: Secret, *, ca=None):
        if key is None:
            raise ValueError("Read the Gemini key from Vector's vault.")
        super().__init__(key, "https://generativelanguage.googleapis.com/v1beta", ca=ca)

    def _body(self, messages, limit):
        system = [item.text for item in messages if item.role == "system"]
        body = {"contents": [{"role": "model" if item.role == "assistant" else "user", "parts": [{"text": item.text}]}
                             for item in messages if item.role != "system"],
                "generationConfig": {"maxOutputTokens": limit, "candidateCount": 1}}
        if system:
            body["systemInstruction"] = {"parts": [{"text": "\n".join(system)}]}
        return body

    def _headers(self):
        return {"x-goog-api-key": self._key.reveal()}

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]:
        """Read one candidate and meter visible output plus reasoning tokens."""
        result = await self._post(f"/models/{quote(model, safe='')}:generateContent",
                                  self._body(messages, limit), self._headers())
        candidate = result["candidates"][0]
        answer = "".join(part["text"] for part in candidate["content"]["parts"]
                         if "text" in part and not part.get("thought"))
        return Reply(answer, _gemini_usage(result["usageMetadata"]))

    async def propose(self, model: str, messages: tuple[Message, ...], tools: tuple[ToolDef, ...],
                      limit: int, key: str) -> Reply[Turn]:
        """generateContent with functionDeclarations. Returns text parts and functionCall parts."""
        body = self._body(messages, limit)
        if tools:
            body["tools"] = [{"functionDeclarations": [
                {"name": tool.name, "description": tool.description, "parametersJsonSchema": tool.schema}
                for tool in tools]}]
        result = await self._post(f"/models/{quote(model, safe='')}:generateContent", body, self._headers())
        parts = result["candidates"][0]["content"]["parts"]
        text = "".join(part["text"] for part in parts if "text" in part and not part.get("thought"))
        calls = tuple(ToolCall(part["functionCall"].get("id") or f"call-{number}", part["functionCall"]["name"],
                               _json_text(part["functionCall"].get("args") or {}))
                      for number, part in enumerate(parts) if "functionCall" in part)
        return Reply(Turn(text, calls), _gemini_usage(result["usageMetadata"]))

    async def stream(self, model: str, messages: tuple[Message, ...], limit: int,
                     key: str) -> AsyncIterator[Delta | StreamEnd]:
        """streamGenerateContent with alt=sse. Usage metadata is read from the last chunk that has it."""
        path = f"/models/{quote(model, safe='')}:streamGenerateContent?alt=sse"
        meta = None
        async for event in self._events(path, self._body(messages, limit), self._headers()):
            if "error" in event:
                raise Unavailable("The model provider reported an error during the stream.")
            meta = event.get("usageMetadata", meta)
            for candidate in event.get("candidates") or []:
                for part in (candidate.get("content") or {}).get("parts") or []:
                    if "text" in part and not part.get("thought"):
                        if type(part["text"]) is not str:
                            raise Unavailable(_NO_RESPONSE)
                        yield Delta(part["text"])
        yield StreamEnd(_gemini_usage(meta) if meta is not None else None)

    async def embed(self, model: str, texts: tuple[str, ...], key: str) -> Reply[list[list[float]]]:
        """Embed a bounded batch, reserving the estimate when usage is absent."""
        resource = f"models/{quote(model, safe='')}"
        data = await self._post(f"/{resource}:batchEmbedContents", {
            "requests": [{"model": resource, "content": {"parts": [{"text": text}]}} for text in texts],
        }, {"x-goog-api-key": self._key.reveal()})
        return Reply([item["values"] for item in data["embeddings"]], None)
