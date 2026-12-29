"""Tests of an app in the test process: no port, no network.

    from vector2.testing import Client, caller

    async with Client(app) as client:
        order = await client.call(Orders.place, Order("tea"), caller=caller("ada", allow=["orders:write"]))
        assert (await client.get(f"/orders/{order.id}")).status == 401

Every call passes the engine as a request does: who may enter, rates, guards,
validation and the response model. Add `testing` to `[modules] use` for the dev
flavor. The module never opens in `release`, and refuses an app with a database
that is not marked for tests."""

from vector2 import _engine
from vector2.testing._blocking import Blocking
from vector2.testing._client import Client, Response, caller
from vector2.testing._clock import MovedClock
from vector2.testing._jobs import JobFailed, JobRun, SentJob
from vector2.testing._reply import Reply
from vector2.testing._sent import Sent, SentAttachment, SentCall, SentEvent, SentMail, SentMessage

__all__ = [
    "Blocking",
    "Client",
    "DpopKey",
    "JobFailed",
    "JobRun",
    "MovedClock",
    "Reply",
    "Response",
    "Sent",
    "SentAttachment",
    "SentCall",
    "SentEvent",
    "SentJob",
    "SentMail",
    "SentMessage",
    "caller",
]

# For a test of bound tokens (`dpop` of the login): a key of a client and its proofs.
DpopKey = _engine.DpopKey
