"""Caller-scoped model calls with durable metering and typed results."""

import asyncio
import inspect
import json
import logging
import math
import re
import time
from collections.abc import AsyncIterator, Callable, Mapping, Sequence
from contextlib import suppress
from dataclasses import dataclass, replace
from hashlib import sha256
from typing import Any, Literal, Protocol
from uuid import uuid4

from vector2 import _native
from vector2.ai.ledger import Alert, AlertPolicy, Ledger, Quota, Usage
from vector2.ai.redact import Privacy, Redaction, StreamRestorer
from vector2.ai.run import use
from vector2.core.errors import (
    DeadlineExceeded,
    Forbidden,
    Invalid,
    Unavailable,
    VectorError,
)
from vector2.core.types import shape_of
from vector2.data import batch
from vector2.runtime.scope import seconds, shield

_IDENT = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:/-]{0,119}")
_FEATURE_BYTES = 128
_TOOL = re.compile(r"[A-Za-z0-9_-]{1,64}")
_MAX_BYTES = 262144
_MAX_TEXTS = 128
_MAX_TOOLS = 32
_MAX_SCHEMA = 16384
_BREAKER_FAILURES = 5
_BREAKER_RETRY = 30.0
_MAX_BREAKERS = 256
_log = logging.getLogger("vector2.ai")
# Warnings never hold up an answer for longer than this, query and hook together.
_WARN_SECONDS = 2.0
# The spike scan runs at most this often per tenant and worker.
_SPIKE_EVERY = 60.0
_MAX_SPIKE_TENANTS = 256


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


@dataclass(frozen=True, slots=True)
class Delta:
    """One piece of streamed model text."""

    text: str


@dataclass(frozen=True, slots=True)
class StreamEnd:
    """The last event of a stream, with the usage the provider reported, if any."""

    usage: Usage | None


@dataclass(frozen=True, slots=True)
class ToolDef:
    """A tool the model may propose a call to. `schema` is a JSON Schema object for its arguments."""

    name: str
    description: str
    schema: dict

    def __post_init__(self) -> None:
        if type(self.name) is not str or not _TOOL.fullmatch(self.name):
            raise ValueError("Name tools with 1 to 64 letters, digits, underscores or hyphens.")
        if type(self.description) is not str or len(self.description.encode("utf-8")) > 1024:
            raise ValueError("Describe each tool in up to 1024 bytes.")
        if type(self.schema) is not dict or self.schema.get("type") != "object":
            raise ValueError("Give each tool a JSON Schema object for its arguments.")
        try:
            size = len(json.dumps(self.schema, allow_nan=False).encode("utf-8"))
        except (TypeError, ValueError, RecursionError):
            raise ValueError("Give each tool a JSON-serializable schema.") from None
        if size > _MAX_SCHEMA:
            raise ValueError("Keep each tool schema within 16 KiB.")


@dataclass(frozen=True, slots=True)
class ToolCall:
    """A proposed call. The model names a tool and gives JSON text for its arguments. Nothing runs here."""

    id: str
    name: str
    arguments: str


@dataclass(frozen=True, slots=True)
class Turn:
    """One model turn: its text, and any tool calls it proposed."""

    text: str
    calls: tuple[ToolCall, ...]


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

    def stream(self, model: str, messages: tuple[Message, ...], limit: int,
               key: str) -> AsyncIterator[Delta | StreamEnd]: ...

    async def propose(self, model: str, messages: tuple[Message, ...], tools: tuple[ToolDef, ...],
                      limit: int, key: str) -> Reply[Turn]: ...


@dataclass(frozen=True, slots=True)
class Llm:
    """Model limits and estimated pricing in integer micro-units per token."""

    provider: Provider
    name: str
    max_input: int = 8192
    max_output: int = 512
    input_price: int = 0
    output_price: int = 0
    # Optional rates for cache hits and cache writes. None bills them at input_price, as before.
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


def _messages(messages) -> tuple[Message, ...]:
    if not isinstance(messages, Sequence) or not 1 <= len(messages) <= _MAX_TEXTS:
        raise Invalid("Supply from 1 to 128 model messages.")
    messages = tuple(messages)
    if any(type(message) is not Message or message.role not in ("system", "user", "assistant")
           for message in messages):
        raise Invalid("Use declared model message roles and text.")
    return messages


def _tools(tools) -> tuple[ToolDef, ...]:
    if not isinstance(tools, Sequence) or len(tools) > _MAX_TOOLS:
        raise Invalid("Offer from 0 to 32 tools.")
    tools = tuple(tools)
    if any(type(tool) is not ToolDef for tool in tools) or len({tool.name for tool in tools}) != len(tools):
        raise Invalid("Offer distinct ToolDef values.")
    return tools


def _structured(hint, value: str):
    try:
        result, findings = _native.check(shape_of(hint, "model result"), value)
    except (ValueError, TypeError, RecursionError, VectorError):
        raise Invalid("The model result did not match its declared type.") from None
    if findings:
        raise Invalid("The model result did not match its declared type.")
    return result


async def _next(source, deadline: float):
    """The next stream event, or None at the end. The model deadline covers every wait."""
    try:
        async with asyncio.timeout_at(deadline):
            return await anext(source)
    except StopAsyncIteration:
        return None
    except TimeoutError:
        raise DeadlineExceeded("The model deadline expired. Check the usage ledger before retrying.") from None


async def _close(source) -> None:
    """Close a provider stream, which also closes its HTTP connection."""
    with suppress(Exception):
        await source.aclose()


def _operation() -> str:
    """The running operation's name, used as the usage feature when the caller names none."""
    request = batch.request()
    name = str(request.where) if request is not None and request.where else ""
    return name.encode("utf-8")[:_FEATURE_BYTES].decode("utf-8", "ignore").replace("\0", "")


class _Breaker:
    """Per-worker circuit breaker for one provider and model. It opens after five failures in a row."""

    def __init__(self, clock=time.monotonic):
        self._clock, self._failures, self._opened, self._trial = clock, 0, None, False

    def allow(self) -> bool:
        if self._opened is None:
            return True
        if self._trial or self._clock() - self._opened < _BREAKER_RETRY:
            return False
        self._trial = True  # One trial call after the retry period.
        return True

    def success(self) -> None:
        self._failures, self._opened, self._trial = 0, None, False

    def failure(self) -> None:
        if self._trial:
            self._trial, self._opened = False, self._clock()
            return
        if self._opened is not None:
            return
        self._failures += 1
        if self._failures >= _BREAKER_FAILURES:
            self._opened = self._clock()

    def refused(self, error: Rejected) -> None:
        """Overload and rate-limit answers count as failures. A bad request or key does not."""
        self.failure() if error.retryable else self.release()

    def release(self) -> None:
        """A trial ended without a verdict, such as a refused quota or a cancelled call."""
        self._trial = False


class AI:
    """An opt-in model gateway backed by PostgreSQL quotas and a usage ledger."""

    def __init__(self, ledger: Ledger, *, tenant: Quota, user: Quota,
                 timeout: str | float = "20s", retries: int = 1,
                 model: Llm | None = None, embedding: Llm | None = None,
                 privacy: Privacy | None = None, alerts: AlertPolicy | None = None,
                 on_alert: Callable[[Alert], Any] | None = None):
        duration = seconds(timeout)
        if not 0 < duration <= 60 or type(retries) is not int or not 0 <= retries <= 3:
            raise ValueError("Set a model deadline up to 60 seconds and up to three retries.")
        self._ledger, self._tenant, self._user = ledger, tenant, user
        self._timeout, self._retries = duration, retries
        self._breakers: dict[tuple[object, str], _Breaker] = {}
        # The configured defaults, used by operations such as @rag and @cag.
        self.model, self.embedding = model, embedding
        # Redaction of outgoing text, spend warnings, and the app's hook for those warnings.
        self._privacy = Privacy() if privacy is None else privacy
        self._alerts = AlertPolicy() if alerts is None else alerts
        self._on_alert = on_alert
        self._spike_at: dict[str, float] = {}

    async def chat[T](self, model: Llm, messages: Sequence[Message], *, key: str,
                      output: type[T] | None = None, fallback: Llm | None = None,
                      feature: str = "") -> T | str:
        """Run one metered chat call, optionally decoding a P06 response type."""
        reply = await self._chat(model, messages, key=key, fallback=fallback, feature=feature,
                                 json_text=output is not None)
        return reply.value if output is None else _structured(output, reply.value)

    async def complete(self, model: Llm, messages: Sequence[Message], *, key: str,
                       fallback: Llm | None = None, feature: str = "") -> Reply[str]:
        """Run one metered chat call and return its text with the usage the provider reported.

        `feature` names the operation for the usage report. It does not change admission."""
        return await self._chat(model, messages, key=key, fallback=fallback, feature=feature, json_text=False)

    async def _chat(self, model, messages, *, key, fallback, feature, json_text) -> Reply[str]:
        messages = _messages(messages)
        sent, redaction, estimate = self._outbound(messages)
        reply = await self._call("chat", model, sent, estimate, key, fallback, feature)
        if type(reply.value) is not str or _bytes(reply.value) > _MAX_BYTES:
            raise Invalid("The model returned unsupported or oversized chat content.")
        if redaction is not None:
            reply = replace(reply, value=redaction.restore(reply.value, json_text=json_text))
        return reply

    def _outbound(self, messages: tuple[Message, ...], extra: tuple[str, ...] = ()):
        """The messages to send, with redacted text when the app turned redaction on.

        The estimate covers both the original and the redacted text, because a placeholder can be longer."""
        who = caller()
        plain = _estimate(tuple(m.text for m in messages) + extra)
        redaction = self._redaction(who)
        if redaction is None:
            return messages, None, plain
        sent = tuple(replace(m, text=redaction.redact(m.text)) for m in messages)
        return sent, redaction, max(plain, _estimate(tuple(m.text for m in sent) + extra))

    def _redaction(self, who) -> Redaction | None:
        privacy = self._privacy
        if not privacy.active:
            return None
        literals: tuple = ()
        if privacy.literals is not None:
            try:
                literals = tuple(privacy.literals())
            except Exception:  # noqa: BLE001 - fail closed: the text is not sent unredacted
                raise Unavailable("The AI privacy rules could not be read. The call was not sent.") from None
        return Redaction(literals, tenant=who.tenant, privacy=privacy, limit=_MAX_BYTES)

    async def propose(self, model: Llm, messages: Sequence[Message], tools: Sequence[ToolDef], *,
                      key: str, fallback: Llm | None = None, feature: str = "") -> Reply[Turn]:
        """Ask for text or tool-call proposals. Tools are only proposed here; the caller decides what runs.

        Placeholders are restored in the text of a proposal, never in its tool arguments."""
        messages, tools = _messages(messages), _tools(tools)
        schemas = tuple(json.dumps(tool.schema, sort_keys=True) for tool in tools)
        sent, redaction, estimate = self._outbound(messages, schemas)
        reply = await self._call("tools", model, (sent, tools), estimate, key, fallback, feature)
        turn = reply.value
        if type(turn) is not Turn or _bytes(turn.text) > _MAX_BYTES or any(
                type(call) is not ToolCall or len(call.arguments.encode("utf-8")) > 65536 for call in turn.calls):
            raise Invalid("The model returned an invalid tool proposal.")
        if redaction is not None:
            reply = replace(reply, value=Turn(redaction.restore(turn.text), turn.calls))
        return reply

    async def embed(self, model: Llm, texts: Sequence[str], *, key: str, feature: str = "") -> list[list[float]]:
        """Run one metered embedding batch with finite bounded vectors. Redacted text is embedded.

        Placeholders are the same on every call for the same value, so a query and a stored
        passage with the same email still match."""
        if not isinstance(texts, Sequence) or isinstance(texts, str) or not 1 <= len(texts) <= _MAX_TEXTS:
            raise Invalid("Supply from 1 to 128 model inputs.")
        texts = tuple(texts)
        sent, estimate = self._outbound_texts(texts)
        result = (await self._call("embed", model, sent, estimate, key, None, feature)).value
        if (type(result) is not list or len(result) != len(texts) or any(
            type(vector) is not list or not 1 <= len(vector) <= 4096 or any(
                type(n) not in (int, float) or not -1e18 <= n <= 1e18 or not math.isfinite(n) for n in vector
            ) for vector in result
        )):
            raise Invalid("The model provider returned invalid embeddings.")
        if len({len(vector) for vector in result}) != 1:
            raise Invalid("The model provider returned inconsistent embedding dimensions.")
        return result

    def _outbound_texts(self, texts: tuple[str, ...]):
        who = caller()
        plain = _estimate(texts)
        redaction = self._redaction(who)
        if redaction is None:
            return texts, plain
        sent = tuple(redaction.redact(text) for text in texts)
        return sent, max(plain, _estimate(sent))

    async def stream(self, model: Llm, messages: Sequence[Message], *, key: str,
                     fallback: Llm | None = None, feature: str = "") -> AsyncIterator[str]:
        """Yield model text as it arrives, under the same quota, deadline, output limit and settlement as chat.

        A fallback is used only when the first event fails. After text has been yielded there is no
        retry and no fallback. Structured output is not streamed; use `chat` for a checked result.
        Closing the iterator closes the provider connection and settles the call as uncertain.
        """
        messages = _messages(messages)
        sent, redaction, estimate = self._outbound(messages)
        who, request_id = self._begin(key, model, fallback, estimate)
        deadline = asyncio.get_running_loop().time() + self._timeout
        for index, candidate in enumerate((model, fallback)):
            if candidate is None:
                break
            reservation_key, budget, reservation = await self._reserve(
                "chat", candidate, index, key, who, request_id, feature)
            breaker = self._breaker(candidate)
            if not breaker.allow():
                await shield(self._ledger.settle(reservation, status="failed"))
                continue
            source = candidate.provider.stream(candidate.name, sent, candidate.max_output, reservation_key)
            try:
                part = await _next(source, deadline)
            except Rejected as error:
                await _close(source)
                breaker.refused(error)
                await shield(self._ledger.settle(reservation, status="failed"))
                continue
            except BaseException as error:  # noqa: BLE001 - every stop, including cancel, is settled
                await _close(source)
                raise await self._lost(breaker, reservation, error)
            usage, received = None, 0
            restorer: StreamRestorer | None = None if redaction is None else redaction.stream()
            try:
                while part is not None:
                    if type(part) is Delta:
                        received += _bytes(part.text)
                        if received > _MAX_BYTES:
                            raise Invalid("The model returned oversized content.")
                        text = part.text if restorer is None else restorer.push(part.text)
                        if text:
                            yield text
                    elif type(part) is StreamEnd:
                        usage = part.usage
                    else:
                        raise Unavailable("The model provider returned an invalid stream event.")
                    part = await _next(source, deadline)
                tail = "" if restorer is None else restorer.end()
                if tail:
                    yield tail
            except BaseException as error:  # noqa: BLE001 - every stop, including cancel, is settled
                await _close(source)
                raise await self._lost(breaker, reservation, error)
            breaker.success()
            try:
                actual = candidate.price(usage) if usage is not None else None
            except VectorError:
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The reported usage exceeded the accounting range.") from None
            await shield(self._ledger.settle(reservation, actual))
            await self._warn(who.tenant, 0 if actual is None else actual.cost)
            if actual is not None and (actual.input > budget.input or actual.output > budget.output):
                raise Invalid("The model provider exceeded a configured token limit.")
            return
        raise Unavailable("The configured model provider refused the call. Check its settings and retry later.")

    def _breaker(self, candidate: Llm) -> _Breaker:
        key = (candidate.provider, candidate.name)
        found = self._breakers.get(key)
        if found is None:
            if len(self._breakers) >= _MAX_BREAKERS:
                del self._breakers[next(iter(self._breakers))]
            found = self._breakers[key] = _Breaker()
        return found

    def _begin(self, key, model, fallback, estimated_input):
        who = caller()
        if type(key) is not str or not _IDENT.fullmatch(key):
            raise Invalid("Supply a short stable idempotency key for the model call.")
        if any(estimated_input > candidate.max_input for candidate in (model, fallback) if candidate is not None):
            raise Invalid("Reduce the model input to its token budget.")
        return who, str(uuid4())

    async def _reserve(self, kind, candidate, index, key, who, request_id, feature=""):
        reservation_key = sha256(f"vector:model:{kind}:{index}:{key}".encode()).hexdigest()
        budget = candidate.price(Usage(input=candidate.max_input,
                                       output=0 if kind == "embed" else candidate.max_output))
        use(tokens=budget.input + budget.output, in_turn=True)
        reservation = await self._ledger.reserve(
            who.tenant, who.user_id, reservation_key, candidate.provider.name, candidate.name, budget,
            tenant_quota=self._tenant, user_quota=self._user, request_id=request_id,
            lease=math.ceil(self._timeout) + 5, feature=feature or _operation(),
        )
        return reservation_key, budget, reservation

    async def _lost(self, breaker: _Breaker, reservation, error: BaseException) -> BaseException:
        """Settle a call that stopped early. Its usage is unknown, so the estimate stays charged."""
        if isinstance(error, (asyncio.CancelledError, GeneratorExit)):
            breaker.release()
            await shield(self._ledger.settle(reservation, status="uncertain"))
            return error
        breaker.failure()
        await shield(self._ledger.settle(reservation, status="uncertain"))
        if isinstance(error, (TimeoutError, DeadlineExceeded)):
            return DeadlineExceeded("The model timed out. Check the usage ledger before retrying.")
        if isinstance(error, VectorError):
            return error
        return Unavailable("The model call could not be confirmed. Check its usage before retrying.")

    async def _call(self, kind, model, inputs, estimated_input, key, fallback, feature=""):
        who, request_id = self._begin(key, model, fallback, estimated_input)
        # Keep the parent operation key stable even when it falls back.
        try:
            async with asyncio.timeout(self._timeout) as lifetime:
                reply = await self._dispatch(kind, inputs, key, model, fallback, who, request_id, lifetime, feature)
        except TimeoutError:
            raise DeadlineExceeded("The model deadline expired. Check the usage ledger before retrying.") from None
        # Outside the model deadline: a settled answer is never lost to a slow warning.
        await self._warn(who.tenant, 0 if reply.usage is None else reply.usage.cost)
        return reply

    async def _dispatch(self, kind, inputs, key, model, fallback, who, request_id, lifetime, feature=""):
        for index, candidate in enumerate((model, fallback)):
            if candidate is None:
                break
            reservation_key, budget, reservation = await self._reserve(
                kind, candidate, index, key, who, request_id, feature)
            breaker = self._breaker(candidate)
            if not breaker.allow():
                await shield(self._ledger.settle(reservation, status="failed"))
                continue
            try:
                result = await self._attempt(kind, candidate, inputs, reservation_key)
            except Rejected as error:
                breaker.refused(error)
                await shield(self._ledger.settle(reservation, status="failed"))
                continue
            except asyncio.CancelledError:
                breaker.release()
                await shield(self._ledger.settle(reservation, status="uncertain" if lifetime.expired() else "cancelled"))
                raise
            except (TimeoutError, DeadlineExceeded):
                breaker.failure()
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise DeadlineExceeded("The model timed out. Check the usage ledger before retrying.") from None
            except Exception:  # noqa: BLE001 - any provider failure becomes one safe error
                breaker.failure()
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The model call could not be confirmed. Check its usage before retrying.") from None
            if type(result) is not Reply or (result.usage is not None and type(result.usage) is not Usage):
                breaker.failure()
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The model provider returned an invalid response.")
            try:
                actual = candidate.price(result.usage) if result.usage is not None else None
            except VectorError:
                breaker.failure()
                await shield(self._ledger.settle(reservation, status="uncertain"))
                raise Unavailable("The reported usage exceeded the accounting range.") from None
            breaker.success()
            await shield(self._ledger.settle(reservation, actual))
            if actual is not None and (actual.input > budget.input or actual.output > budget.output):
                raise Invalid("The model provider exceeded a configured token limit.")
            return Reply(result.value, actual)
        raise Unavailable("The configured model provider refused the call. Check its settings and retry later.")

    def _spike_due(self, tenant: str) -> bool:
        """True at most once a minute per tenant. The map is bounded, so a flood of tenants cannot grow it."""
        now = time.monotonic()
        last = self._spike_at.get(tenant)
        if last is not None and now - last < _SPIKE_EVERY:
            return False
        if last is None and len(self._spike_at) >= _MAX_SPIKE_TENANTS:
            del self._spike_at[next(iter(self._spike_at))]
        self._spike_at[tenant] = now
        return True

    async def _warn(self, tenant: str, cost: int) -> None:
        """Give the spend warnings that are due. Bounded to two seconds for the query and the hook together.

        A call that cost nothing checks nothing. The hook runs in a thread, so a slow or blocking
        hook cannot stall the loop. Any failure is logged without values and never reaches the caller."""
        policy = self._alerts
        if cost <= 0 or (policy.budget_share == 0 and policy.spike_factor == 0):
            return
        try:
            async with asyncio.timeout(_WARN_SECONDS):
                alerts = await self._ledger.warnings(
                    tenant, daily_limit=self._tenant.daily_cost, monthly_limit=self._tenant.monthly_cost,
                    policy=policy, check_spike=policy.spike_factor > 0 and self._spike_due(tenant))
                for alert in alerts:
                    _log.warning("AI spend warning %s for window %s: observed %d, threshold %d",
                                 alert.kind, alert.window, alert.observed, alert.threshold)
                    if self._on_alert is None:
                        continue
                    try:
                        outcome = await asyncio.to_thread(self._on_alert, alert)
                        if inspect.isawaitable(outcome):
                            await outcome
                    except Exception:  # noqa: BLE001 - a failing app hook never breaks a model call
                        _log.warning("The AI spend warning hook failed.")
        except Exception:  # noqa: BLE001 - warnings are best effort; a timeout lands here too
            _log.warning("AI spend warnings were skipped.")

    async def _attempt(self, kind, model, inputs, key):
        for attempt in range(self._retries + 1):
            try:
                if kind == "chat":
                    return await model.provider.chat(model.name, inputs, model.max_output, key)
                if kind == "tools":
                    messages, tools = inputs
                    return await model.provider.propose(model.name, messages, tools, model.max_output, key)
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
