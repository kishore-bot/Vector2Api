"""What the app sent during a test, and the jobs it put in. In a test nothing
leaves the computer: the modules in Rust keep it, and this reads it."""

import asyncio
import base64
import dataclasses
import json
from datetime import UTC, datetime

from vector2 import _engine
from vector2.testing._jobs import SentJob


@dataclasses.dataclass(frozen=True, slots=True)
class SentEvent:
    """One stored event: its id, the name of its type, its tenant and its data."""

    id: str
    name: str
    tenant: str
    data: object


@dataclasses.dataclass(frozen=True, slots=True)
class SentAttachment:
    filename: str
    content_type: str
    data: bytes


@dataclasses.dataclass(frozen=True, slots=True)
class SentMail:
    """One mail that was checked and built, and then kept."""

    id: str
    sender: str
    to: tuple[str, ...]
    cc: tuple[str, ...]
    bcc: tuple[str, ...]
    subject: str
    text: str
    html: str | None
    reply_to: str | None
    attachments: tuple[SentAttachment, ...]


@dataclasses.dataclass(frozen=True, slots=True)
class SentCall:
    """One call of `vector2.http`. `status` is that of the answer of the test;
    None: the test had no answer for it, and the call failed."""

    method: str
    url: str
    body: object
    key: str | None
    status: int | None


@dataclasses.dataclass(frozen=True, slots=True)
class SentMessage:
    """One text message ("sms") or push ("push") of `notify`."""

    way: str
    to: str
    title: str
    text: str


def _mail(one: dict) -> SentMail:
    attached = tuple(
        SentAttachment(name, kind, base64.b64decode(data)) for name, kind, data in one.pop("attachments")
    )
    for field in ("to", "cc", "bcc"):
        one[field] = tuple(one[field])
    return SentMail(attachments=attached, **one)


def _body(text: str | None):
    if text is None:
        return None
    try:
        return json.loads(text)
    except ValueError:
        return text


async def _read(what: str) -> list:
    return json.loads(await _engine.module_ask("testing.sent/1", (what,), None, ""))


class Sent:
    """`client.sent`. It starts where the client started."""

    def __init__(self):
        self._mark: int | None = None
        self._why = "the client has not started"
        # The jobs that a database that was not made new had already.
        self._old_jobs: frozenset[str] = frozenset()

    async def _start(self):
        """Keeps the place of the newest event and the jobs that are there. An app
        without the module has nothing to read."""
        try:
            flow = _engine.module_flow("events.tail/1", (None,), "")
            try:
                async with asyncio.timeout(10):
                    self._mark = json.loads(await anext(flow))[0]
            finally:
                flow.close()
        except Exception as error:
            self._mark, self._why = None, str(error)
        try:
            self._old_jobs = frozenset(one["id"] for one in await _read("jobs"))
        except Exception:
            # No module jobs: `jobs()` says so.
            self._old_jobs = frozenset()

    async def mails(self) -> list[SentMail]:
        """The mails of this client, also those of a `Mailer()` that the code
        made itself and those that other modules send, in their order."""
        return [_mail(one) for one in await _read("mails")]

    async def calls(self) -> list[SentCall]:
        """The calls of `vector2.http`, in their order."""
        return [SentCall(**(one | {"body": _body(one["body"])})) for one in await _read("calls")]

    async def messages(self) -> list[SentMessage]:
        """The text messages and pushes that `notify` has delivered so far."""
        return [SentMessage(**one) for one in await _read("messages")]

    async def jobs(self) -> list[SentJob]:
        """The jobs that were put in since the client started, the oldest first,
        with their state now."""
        return [
            SentJob(**(one | {"due": datetime.fromtimestamp(one["due"] / 1_000_000, UTC)}))
            for one in await _read("jobs")
            if one["id"] not in self._old_jobs
        ]

    async def events(self, *, quiet: float = 0.5) -> list[SentEvent]:
        """The stored events of this client, of all tenants, in their order. It
        waits until none has come for `quiet` seconds."""
        if self._mark is None:
            raise RuntimeError(f"sent.events needs the module events and its tables: {self._why}")
        flow = _engine.module_flow("events.tail/1", (self._mark,), "")
        found = []
        try:
            while True:
                try:
                    async with asyncio.timeout(quiet):
                        item = json.loads(await anext(flow))
                except (TimeoutError, StopAsyncIteration):
                    return found
                # A single value only says where a tail starts.
                if len(item) == 5:
                    _place, ident, name, tenant, data = item
                    found.append(SentEvent(ident, name, tenant, json.loads(data)))
        finally:
            flow.close()
