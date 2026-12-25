"""Signed incoming calls. The databases are chosen as in test_one_orm.py."""

import asyncio
import contextlib
import hashlib
import hmac
import json
import time
import uuid
from dataclasses import dataclass

import pytest

from test_one_orm import target
from vector2 import App, Db, Secret, StartupError, unit
from vector2.config.settings import _test_database, settings
from vector2.core.errors import Conflict, DatabaseError
from vector2.core.reply import Request
from vector2.testing import TestApp
from vector2.webhooks import MODELS, Delivery, GitHub, Hmac, Stripe, webhook

__all__ = ["target"]

SECRET, OLD = "whsec_new_0123456789abcdef", "whsec_old_0123456789abcdef"


@dataclass
class Data:
    amount: int


@dataclass
class StripeEvent:
    id: str
    type: str
    data: Data


@dataclass
class Push:
    ref: str


@settings("acme")
class Acme(Hmac):
    signature_header: str = "x-acme-signature"


class Log:
    handled: list[str]
    fail: bool = False
    conflict: bool = False


LOG = Log()


@unit
class Hooks:
    db: Db

    @webhook(path="/stripe", sender=Stripe)
    async def paid(self, event: StripeEvent) -> None:
        await asyncio.sleep(0.2)
        if LOG.fail:
            raise RuntimeError("the handler failed")
        if LOG.conflict:
            raise Conflict("a row of the app is there already")
        LOG.handled.append(event.id)

    @webhook(path="/github", sender=GitHub)
    async def pushed(self, delivery: Delivery, event: Push) -> None:
        LOG.handled.append(f"{delivery.kind}:{delivery.id}:{event.ref}")

    @webhook(path="/acme", sender=Acme)
    async def other(self, event: StripeEvent) -> None:
        LOG.handled.append(event.id)


def sign(secret: str, message: bytes) -> str:
    return hmac.new(secret.encode(), message, hashlib.sha256).hexdigest()


def stripe(body: bytes, *secrets: str, at: float | None = None):
    stamp = int(time.time() if at is None else at)
    signatures = ",".join(f"v1={sign(one, f'{stamp}.'.encode() + body)}" for one in secrets or (SECRET,))
    return [("stripe-signature", f"t={stamp},{signatures},v0=ab")]


def event(id: str | None = None, **more) -> bytes:
    return json.dumps({"id": id or f"evt_{uuid.uuid4().hex}", "type": "paid", "livemode": False,
                       "data": {"amount": 5, "currency": "eur"}, **more}).encode()


@pytest.fixture(autouse=True)
def in_the_folder(request, monkeypatch):
    """The app opens the SQLite file of the target, which is a relative name."""
    if "target" in request.fixturenames:
        monkeypatch.chdir(request.getfixturevalue("target").folder)


@contextlib.asynccontextmanager
async def serving(target, **stripe_fields):
    LOG.handled, LOG.fail, LOG.conflict = [], False, False
    async with target.open() as db:
        with contextlib.suppress(DatabaseError, Conflict):  # a server keeps its tables
            await db.create_tables(*MODELS)
    token = _test_database.set(target.settings)
    try:
        app = App(Hooks, config={}, provide=[
            Stripe(Secret(SECRET), **stripe_fields), GitHub(Secret(SECRET)), Acme(Secret(SECRET))])
    finally:
        _test_database.reset(token)
    async with TestApp(app) as client:
        async def send(path, body, headers):
            reply = await client.request("POST", f"/hooks/{path}", body=body, headers=headers, timeout=20)
            return reply.status

        yield send


async def test_the_signature_is_over_the_exact_bytes(target):
    async with serving(target) as send:
        body = event("evt_a" + target.kind + uuid.uuid4().hex)
        good = stripe(body)
        assert await send("stripe", body + b" ", good) == 401
        assert await send("stripe", body, stripe(body, "another secret 0123456789")) == 401
        assert await send("stripe", body, []) == 401
        assert await send("stripe", body, stripe(body, at=time.time() - 301)) == 401
        assert await send("stripe", body, stripe(body, at=time.time() + 400)) == 401  # a slow request comes nearer
        assert await send("stripe", body, stripe(body, OLD)) == 401
        assert LOG.handled == []
        assert await send("stripe", body, good) == 200
        assert len(LOG.handled) == 1


async def test_both_secrets_work_while_one_is_replaced(target):
    async with serving(target, old_secret=Secret(OLD)) as send:
        for secrets in ((OLD,), (SECRET,), ("unknown secret 0123456789", OLD)):
            body = event()
            assert await send("stripe", body, stripe(body, *secrets)) == 200
        assert len(LOG.handled) == 3


async def test_an_event_is_handled_once(target):
    async with serving(target) as send:
        body = event()
        assert await send("stripe", body, stripe(body)) == 200
        assert await send("stripe", body, stripe(body)) == 200
        assert len(LOG.handled) == 1


async def test_two_deliveries_at_the_same_moment(target):
    async with serving(target) as send:
        for number in range(1, 4):
            body = event()
            first = await asyncio.gather(*[send("stripe", body, stripe(body)) for _ in range(5)])
            assert len(LOG.handled) == number and 200 in first and set(first) <= {200, 503}
            assert await send("stripe", body, stripe(body)) == 200
            assert len(LOG.handled) == number


async def test_a_failed_event_can_come_again(target):
    async with serving(target) as send:
        body = event()
        LOG.fail = True
        assert await send("stripe", body, stripe(body)) == 500
        LOG.fail, LOG.conflict = False, True
        # A conflict of the app's own rows is not "handled already".
        assert await send("stripe", body, stripe(body)) == 409
        LOG.conflict = False
        assert await send("stripe", body, stripe(body)) == 200
        assert len(LOG.handled) == 1


async def test_bad_bodies(target):
    async with serving(target, max_bytes=1024) as send:
        for body, status in ((b"[1]", 400), (b"{", 400), (b'{"type": "x"}', 400),
                             (b'{"id": "e", "type": "x", "data": {"amount": "five"}}', 422),
                             (event(padding="a" * 2000), 413)):
            assert await send("stripe", body, stripe(body)) == status, body
        assert LOG.handled == []


async def test_github_does_not_sign_its_id(target):
    async with serving(target) as send:
        body = json.dumps({"ref": f"refs/heads/{uuid.uuid4().hex}", "forced": True}).encode()
        headers = [("x-hub-signature-256", "sha256=" + sign(SECRET, body)), ("x-github-event", "push")]
        one, two = uuid.uuid4().hex, uuid.uuid4().hex
        assert await send("github", body, [*headers, ("x-github-delivery", one)]) == 200
        # A captured call under a new id is the same body, so it is not handled again.
        assert await send("github", body, [*headers, ("x-github-delivery", two)]) == 200
        assert len(LOG.handled) == 1 and LOG.handled[0].startswith(f"push:{one}:refs/heads/")
        assert await send("github", body + b" ", [*headers, ("x-github-delivery", two)]) == 401


async def test_the_general_hmac_sender(target):
    async with serving(target) as send:
        body = event()
        stamp = str(int(time.time()))
        headers = [("x-timestamp", stamp),
                   ("x-acme-signature", "sha256=" + sign(SECRET, stamp.encode() + b"." + body))]
        assert await send("acme", body, [headers[1]]) == 401
        assert await send("acme", body, headers) == 200
        assert len(LOG.handled) == 1


def test_the_example_of_the_github_documentation():
    sender = GitHub(Secret("It's a Secret to Everybody"))
    header = b"sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17"
    request = Request("POST", "/", "", ((b"x-hub-signature-256", header),), b"Hello, World!")
    assert sender.signed(request, 0)


def test_mistakes_stop_the_app(target):
    token = _test_database.set(target.settings)
    try:
        with pytest.raises(StartupError, match="at least 16"):
            App(Hooks, config={}, provide=[Stripe(Secret("short")), GitHub(Secret(SECRET)), Acme(Secret(SECRET))])

        @unit
        class Wrong:
            @webhook(sender=Stripe)
            async def two(self, one: Push, more: Push) -> None: ...

        with pytest.raises(StartupError, match="takes the event"):
            App(Wrong, config={}, provide=[Stripe(Secret(SECRET))])
    finally:
        _test_database.reset(token)
    with pytest.raises(StartupError, match="subclass"):
        webhook(sender=str)


async def test_old_receipts_are_removed(target):
    from datetime import UTC, datetime, timedelta

    from vector2.webhooks import WebhookReceipt
    from vector2.webhooks.pruning import ReceiptPruner

    async with target.open() as db:
        with contextlib.suppress(DatabaseError, Conflict):
            await db.create_tables(*MODELS)
        now = datetime.now(UTC)
        old, kept = uuid.uuid4().hex, uuid.uuid4().hex
        await db.add(WebhookReceipt(id=old, at=now - timedelta(days=31)))
        await db.add(WebhookReceipt(id=kept, at=now - timedelta(days=29)))
        assert await ReceiptPruner(db, timedelta(days=30)).prune() >= 1
        assert await db.find(WebhookReceipt, old, fresh=True) is None
        assert await db.find(WebhookReceipt, kept, fresh=True) is not None


async def test_the_app_removes_old_receipts_by_itself(target, monkeypatch):
    from datetime import UTC, datetime, timedelta

    from vector2.webhooks import WebhookReceipt, pruning

    monkeypatch.setattr(pruning, "FIRST", 0)
    name = uuid.uuid4().hex
    async with target.open() as db:
        with contextlib.suppress(DatabaseError, Conflict):
            await db.create_tables(*MODELS)
        await db.add(WebhookReceipt(id=name, at=datetime.now(UTC) - timedelta(days=41)))
    async with serving(target, keep_days=40):
        async with target.open() as db:
            async with asyncio.timeout(10):
                while await db.find(WebhookReceipt, name, fresh=True) is not None:
                    await asyncio.sleep(0.05)


def test_the_rate_of_a_webhook():
    from vector2 import Access, Rate
    from vector2.webhooks.mark import DEFAULT_RATE

    @unit
    class Rated:
        db: Db

        @webhook(path="/a", sender=GitHub)
        async def a(self, event: Push) -> None: ...

        @webhook(path="/b", sender=GitHub, rate=Rate(7))
        async def b(self, event: Push) -> None: ...

    app = App(Rated, config={"database": {"kind": "sqlite", "name": "rate.db"}}, provide=[GitHub(Secret(SECRET))])
    rates = {operation.path: operation.rate for operation in app._served}
    assert rates == {"/rated/a": DEFAULT_RATE, "/rated/b": Rate(7)}
    # The rate of Access counts for a mark without one.
    from vector2 import Access

    ruled = App(Rated, config={"database": {"kind": "sqlite", "name": "rate.db"}},
                provide=[GitHub(Secret(SECRET)), Access(rate=Rate(5))])
    rates = {operation.path: operation.rate for operation in ruled._compiled}
    assert rates == {"/rated/a": Rate(5), "/rated/b": Rate(7)}


def test_keep_days_is_named_and_read_from_the_settings():
    from vector2.config.settings import Config

    assert Stripe(Secret(SECRET), None, 2048).max_bytes == 2048
    assert Stripe(Secret(SECRET)).keep_days == 30
    assert Config({"stripe": {"secret": SECRET, "keep_days": 90}}).read("stripe", Stripe).keep_days == 90
