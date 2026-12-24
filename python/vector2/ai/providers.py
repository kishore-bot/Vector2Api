"""HTTPS adapters for configured model providers. No client is opened until used."""

import json
import re
import ssl
from urllib.parse import quote, urlsplit

from vector2.ai.gateway import Message, Rejected, Reply
from vector2.ai.ledger import Usage
from vector2.config.secret import Secret
from vector2.core.errors import Overloaded, Unavailable


_RESPONSE_BYTES = 1024 * 1024
_REQUEST_BYTES = 512 * 1024
_PARALLEL = 16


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


class _HttpProvider:
    def __init__(self, key: Secret | None, base: str, *, ca=None):
        url = urlsplit(base)
        if (url.scheme != "https" or not url.hostname or url.username is not None or url.password is not None
                or url.query or url.fragment or "\\" in base or len(base) > 512 or not base.isascii()
                or any(ord(char) <= 32 or ord(char) == 127 for char in base) or url.port == 0):
            raise ValueError("Configure a trusted HTTPS provider base URL.")
        if key is not None and (type(key) is not Secret or not re.fullmatch(r"[\x21-\x7e]{1,4096}", key.reveal())):
            raise ValueError("Read the provider key as a Secret from Vector's vault.")
        self._key, self._base = key, base.rstrip("/")
        self._tls = ssl.create_default_context(cafile=ca) if ca is not None else True
        self._open = 0

    async def _post(self, path, body, headers):
        try:
            import httpx
        except ModuleNotFoundError:
            raise Unavailable("Install the agents extra to use a remote model provider.") from None
        payload = json.dumps(body, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8")
        if len(payload) > _REQUEST_BYTES:
            raise ValueError("The model request exceeded the local size limit.")
        if self._open >= _PARALLEL:
            raise Overloaded("The provider has too many calls in this worker.")
        self._open += 1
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
                    raw = bytearray()
                    async for part in response.aiter_raw():
                        if len(raw) + len(part) > _RESPONSE_BYTES:
                            raise ValueError
                        raw.extend(part)
                    parsed = json.loads(raw)
                    if type(parsed) is not dict:
                        raise ValueError
                    return parsed
        except httpx.TimeoutException:
            raise TimeoutError from None
        except (httpx.HTTPError, ValueError, RecursionError):
            raise Unavailable("The model provider returned no usable response.") from None
        finally:
            self._open -= 1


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

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]:
        """Read one bounded chat response and its reported usage."""
        data = await self._post("/chat/completions", {
            "model": model, self._limit_field: limit, "n": 1, "stream": False,
            "messages": [{"role": message.role, "content": message.text} for message in messages],
        }, self._headers())
        return Reply(data["choices"][0]["message"]["content"], _usage(data["usage"]) if "usage" in data else None)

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

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]:
        """Read one Anthropic text response with cache-aware input counts."""
        system = [item.text for item in messages if item.role == "system"]
        body = {"model": model, "max_tokens": limit,
                "messages": [{"role": item.role, "content": _anthropic_content(item)}
                             for item in messages if item.role != "system"]}
        if system:
            body["system"] = "\n".join(system)
        result = await self._post("/messages", body, {"x-api-key": self._key.reveal(), "anthropic-version": "2023-06-01"})
        usage = result["usage"]
        cached = _int(usage, "cache_read_input_tokens", 0)
        total = _int(usage, "input_tokens") + cached + _int(usage, "cache_creation_input_tokens", 0)
        return Reply("".join(block["text"] for block in result["content"] if block["type"] == "text"),
                     Usage(input=total, output=_int(usage, "output_tokens"), cached=cached,
                           written=_int(usage, "cache_creation_input_tokens", 0)))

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

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]:
        """Read one candidate and meter visible output plus reasoning tokens."""
        system = [item.text for item in messages if item.role == "system"]
        body = {"contents": [{"role": "model" if item.role == "assistant" else "user", "parts": [{"text": item.text}]}
                             for item in messages if item.role != "system"],
                "generationConfig": {"maxOutputTokens": limit, "candidateCount": 1}}
        if system:
            body["systemInstruction"] = {"parts": [{"text": "\n".join(system)}]}
        result = await self._post(f"/models/{quote(model, safe='')}:generateContent", body,
                                  {"x-goog-api-key": self._key.reveal()})
        usage = result["usageMetadata"]
        reasoning = _int(usage, "thoughtsTokenCount", 0)
        candidate = result["candidates"][0]
        answer = "".join(part["text"] for part in candidate["content"]["parts"]
                         if "text" in part and not part.get("thought"))
        return Reply(answer, Usage(input=_int(usage, "promptTokenCount"),
                                  output=_int(usage, "candidatesTokenCount", 0) + reasoning,
                                  cached=_int(usage, "cachedContentTokenCount", 0), reasoning=reasoning))

    async def embed(self, model: str, texts: tuple[str, ...], key: str) -> Reply[list[list[float]]]:
        """Embed a bounded batch, reserving the estimate when usage is absent."""
        resource = f"models/{quote(model, safe='')}"
        data = await self._post(f"/{resource}:batchEmbedContents", {
            "requests": [{"model": resource, "content": {"parts": [{"text": text}]}} for text in texts],
        }, {"x-goog-api-key": self._key.reveal()})
        return Reply([item["values"] for item in data["embeddings"]], None)
