"""Caller-scoped model calls with durable metering and typed results."""

import asyncio
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, replace
from hashlib import sha256
import json
import math
import re
from typing import Literal, Protocol
from uuid import uuid4

from vector2 import _native
from vector2.ai.ledger import Ledger, Quota, Usage
from vector2.ai.run import use
from vector2.core.errors import DeadlineExceeded, Forbidden, Invalid, Unavailable, VectorError
from vector2.core.types import shape_of
from vector2.data import batch
from vector2.runtime.scope import seconds, shield


_IDENT = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:/-]{0,119}")
_MAX_BYTES = 262144
_MAX_TEXTS = 128


@dataclass(frozen=True, slots=True)
class Message:
    """A plain model message with a developer-selected role."""

    role: Literal["system", "user", "assistant"]
    text: str
    # Ask the provider to cache this message and everything before it, where its API supports it.
    cache: bool = False


@dataclass(frozen=True, slots=True)
class Reply[T]:
    """A provider result and its reported usage, when available."""

    value: T
    usage: Usage | None


class Rejected(Exception):
    """A provider explicitly declined before running inference."""

    def __init__(self, *, retryable: bool = False):
        super().__init__("The model provider refused the call.")
        self.retryable = retryable


class Provider(Protocol):
    """A model provider configured by trusted application code."""

    name: str

    async def chat(self, model: str, messages: tuple[Message, ...], limit: int, key: str) -> Reply[str]: ...

    async def embed(self, model: str, texts: tuple[str, ...], key: str) -> Reply[list[list[float]]]: ...


@dataclass(frozen=True, slots=True)
class Llm:
    """Model limits and estimated pricing in integer micro-units per token."""

    provider: Provider
    name: str
    max_input: int = 8192
    max_output: int = 512
    input_price: int = 0
    output_price: int = 0
    # Optional prices for cache hits and cache writes. None bills them at input_price, as before.
    cached_input_price: int | None = None
    cache_write_price: int | None = None

    def __post_init__(self):
        if not (_IDENT.fullmatch(self.name) and _IDENT.fullmatch(self.provider.name)):
            raise ValueError("Choose short, declared provider and model identifiers.")
        optional = (self.cached_input_price, self.cache_write_price)
        for value, maximum in ((self.max_input, _MAX_BYTES), (self.max_output, 16384),
                               (self.input_price, 1000000), (self.output_price, 1000000),
                               *((price, 1000000) for price in optional if price is not None)):
            if type(value) is not int or not 0 <= value <= maximum:
                raise ValueError("Choose bounded token limits and nonnegative integer prices.")
        if self.max_input == 0 or self.max_output == 0:
            raise ValueError("Choose positive model token limits.")

    def price(self, usage: Usage) -> Usage:
        """Estimate cost. Input counts include cache hits and writes, which take their own rates when set."""
        cached = self.input_price if self.cached_input_price is None else self.cached_input_price
        written = self.input_price if self.cache_write_price is None else self.cache_write_price
        fresh = usage.input - usage.cached - usage.written
        if fresh < 0:
            raise Invalid("The reported cache counts exceed the input tokens.")
        cost = (self.input_price * fresh + cached * usage.cached + written * usage.written
                + self.output_price * usage.output)
        return replace(usage, cost=cost)


def caller():
    """Read only identity carried by the authenticated request context."""
    request = batch.request()
    if request is None or request.public or request.caller is None or not request.caller.user_id:
        raise Forbidden("AI needs an authenticated tenant and user.")
    return request.caller


def _bytes(value: str) -> int:
    if type(value) is not str or len(value) > _MAX_BYTES or "\x00" in value:
        raise Invalid("Supply bounded UTF-8 model content.")
    try:
        return len(value.encode("utf-8"))
    except UnicodeEncodeError:
        raise Invalid("Supply bounded UTF-8 model content.") from None


def _estimate(texts: Sequence[str]) -> int:
    # One token per UTF-8 byte and an allowance for each provider envelope.
    return 32 + sum(_bytes(text) + 16 for text in texts)


def _structured(hint, value: str):
    try:
        result, findings = _native.check(shape_of(hint, "model result"), value)
    except (ValueError, TypeError, RecursionError, VectorError):
        raise Invalid("The model result did not match its declared type.") from None
    if findings:
        raise Invalid("The model result did not match its declared type.")
    return result


class AI:
    """An opt-in model gateway backed by PostgreSQL quotas and a usage ledger."""

    def __init__(self, ledger: Ledger, *, tenant: Quota, user: Quota,
                 timeout: str | float = "20s", retries: int = 1,
                 model: Llm | None = None, embedding: Llm | None = None):
        duration = seconds(timeout)
        if not 0 < duration <= 60 or type(retries) is not int or not 0 <= retries <= 3:
            raise ValueError("Set a model deadline up to 60 seconds and up to three retries.")
        self._ledger, self._tenant, self._user = ledger, tenant, user
        self._timeout, self._retries = duration, retries
        # The configured defaults, used by operations such as @rag and @cag.
        self.model, self.embedding = model, embedding

    async def chat[T](self, model: Llm, messages: Sequence[Message], *, key: str,
                      output: type[T] | None = None, fallback: Llm | None = None) -> T | str:
        """Run one metered chat call, optionally decoding a P06 response type."""
        reply = await self.complete(model, messages, key=key, fallback=fallback)
        return reply.value if output is None else _structured(output, reply.value)

    async def complete(self, model: Llm, messages: Sequence[Message], *, key: str,
                       fallback: Llm | None = None) -> Reply[str]:
        """Run one metered chat call and return its text with the usage the provider reported."""
        if not isinstance(messages, Sequence) or not 1 <= len(messages) <= _MAX_TEXTS:
            raise Invalid("Supply from 1 to 128 model messages.")
        messages = tuple(messages)
        if any(type(message) is not Message or message.role not in ("system", "user", "assistant")
               for message in messages):
            raise Invalid("Use declared model message roles and text.")
        estimate = _estimate(tuple(message.text for message in messages))
        reply = await self._call("chat", model, messages, estimate, key, fallback)
        if type(reply.value) is not str or _bytes(reply.value) > _MAX_BYTES:
            raise Invalid("The model returned unsupported or oversized chat content.")
        return reply

    async def embed(self, model: Llm, texts: Sequence[str], *, key: str) -> list[list[float]]:
        """Run one metered embedding batch with finite bounded vectors."""
        if not isinstance(texts, Sequence) or isinstance(texts, str) or not 1 <= len(texts) <= _MAX_TEXTS:
            raise Invalid("Supply from 1 to 128 model inputs.")
        texts = tuple(texts)
        result = (await self._call("embed", model, texts, _estimate(texts), key, None)).value
        if (type(result) is not list or len(result) != len(texts) or any(
            type(vector) is not list or not 1 <= len(vector) <= 4096 or any(
                type(n) not in (int, float) or not -1e18 <= n <= 1e18 or not math.isfinite(n) for n in vector
            ) for vector in result
        )):
            raise Invalid("The model provider returned invalid embeddings.")
        if len({len(vector) for vector in result}) != 1:
            raise Invalid("The model provider returned inconsistent embedding dimensions.")
        return result

    async def _call(self, kind, model, inputs, estimated_input, key, fallback):
        who = caller()
        if type(key) is not str or not _IDENT.fullmatch(key):
            raise Invalid("Supply a short stable idempotency key for the model call.")
        if any(estimated_input > candidate.max_input for candidate in (model, fallback) if candidate is not None):
            raise Invalid("Reduce the model input to its token budget.")
        request_id = str(uuid4())
        # Keep the parent operation key stable even when it falls back.
        try:
            async with asyncio.timeout(self._timeout) as lifetime:
                return await self._dispatch(kind, inputs, key, model, fallback, who, request_id, lifetime)
        except TimeoutError:
            raise DeadlineExceeded("The model deadline expired. Check the usage ledger before retrying.") from None

    async def _dispatch(self, kind, inputs, key, model, fallback, who, request_id, lifetime):
        for index, candidate in enumerate((model, fallback)):
            if candidate is None:
                break
            reservation_key = sha256(f"vector:model:{kind}:{index}:{key}".encode()).hexdigest()
            budget = candidate.price(Usage(input=candidate.max_input,
                                           output=candidate.max_output if kind == "chat" else 0))
            use(tokens=budget.input + budget.output, in_turn=True)
            reservation = await self._ledger.reserve(
                who.tenant, who.user_id, reservation_key, candidate.provider.name, candidate.name, budget,
                tenant_quota=self._tenant, user_quota=self._user, request_id=request_id,
                lease=math.ceil(self._timeout) + 5,
            )
            try:
                result = await self._attempt(kind, candidate, inputs, reservation_key)
            except Rejected:
                await shield(self._ledger.settle(reservation, status="failed"))
                continue
            except asyncio.CancelledError:
                await shield(self._ledger.settle(reservation, status="uncertain" if lifetime.expired() else "cancelled"))
                raise
            except (TimeoutError, DeadlineExceeded):
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise DeadlineExceeded("The model timed out. Check the usage ledger before retrying.") from None
            except Exception:
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The model call could not be confirmed. Check its usage before retrying.") from None
            if type(result) is not Reply or (result.usage is not None and type(result.usage) is not Usage):
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The model provider returned an invalid response.")
            try:
                actual = candidate.price(result.usage) if result.usage is not None else None
            except VectorError:
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The reported usage exceeded the accounting range.") from None
            await shield(self._ledger.settle(reservation, actual))
            if actual is not None and (actual.input > budget.input or actual.output > budget.output):
                raise Invalid("The model provider exceeded a configured token limit.")
            return Reply(result.value, actual)
        raise Unavailable("The configured model provider refused the call. Check its settings and retry later.")

    async def _attempt(self, kind, model, inputs, key):
        for attempt in range(self._retries + 1):
            try:
                if kind == "chat":
                    return await model.provider.chat(model.name, inputs, model.max_output, key)
                return await model.provider.embed(model.name, inputs, key)
            except Rejected as error:
                if not error.retryable or attempt == self._retries:
                    raise
                await asyncio.sleep(0.05 * 2 ** attempt)


def context(values: Mapping[str, str | int | float | bool | None], *, fields: Sequence[str], tokens: int) -> str:
    """Serialize only explicitly declared scalar data fields within a token budget."""
    if type(tokens) is not int or not 1 <= tokens <= _MAX_BYTES or len(fields) > 128:
        raise Invalid("Set a bounded context token and field limit.")
    selected = {}
    for name in fields:
        if type(name) is not str or len(name) > 64 or not name.isidentifier() or name in selected:
            raise Invalid("Declare distinct context field names.")
        value = values.get(name)
        if type(value) not in (str, int, float, bool, type(None)):
            raise Invalid("Only scalar, non-secret context fields can be shared.")
        if type(value) is str:
            _bytes(value)
        selected[name] = value
    try:
        text = json.dumps(selected, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    except (ValueError, TypeError, RecursionError):
        raise Invalid("Only finite, scalar context fields can be shared.") from None
    if _estimate((text,)) > tokens:
        raise Invalid("Reduce context to its configured token budget.")
    return text
