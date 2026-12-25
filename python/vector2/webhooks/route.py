"""The route of a `@webhook` method: check the signature, then handle the event
once, in one transaction with its receipt."""

import hashlib
import inspect
import json
import time
from collections.abc import Callable
from dataclasses import replace
from typing import Any

from vector2 import _native
from vector2.core.errors import Conflict, StartupError
from vector2.core.graph import Graph
from vector2.core.reply import Reply, Request
from vector2.core.types import Shape, hints, shape_of
from vector2.core.unit import UNIT_LIMIT, UNIT_PATH, OperationMark
from vector2.data import batch
from vector2.data.db import Db
from vector2.data.tx import Contended
from vector2.web.routes import raw_route
from vector2.webhooks import pruning
from vector2.webhooks.mark import DEFAULT_RATE
from vector2.webhooks.senders import Delivery, Sender
from vector2.webhooks.stored import WebhookReceipt

# A shorter secret could be guessed.
MIN_SECRET = 16


def operation(graph: Graph, cls: type, name: str, mark: OperationMark, path: str) -> Any:
    where = f"{cls.__name__}.{name}"
    handler = inspect.getattr_static(cls, name)
    shape, event_at, delivery_at = _parameters(handler, where)
    sender_node = graph.find(mark.webhook, where, "app")
    db_node = graph.find(Db, where, "app")
    bound = getattr(graph.values[graph.units[cls]], name)

    async def handle(parts: tuple) -> Reply:
        sender: Sender = graph.values[sender_node]
        request = Request.from_parts(parts)
        if len(request.body) > sender.max_bytes:
            return _answer(413, "the body is too large")
        if not sender.signed(request, time.time()):
            return _answer(401, "the signature is not right")
        data = _json_object(request.body)
        delivery = None if data is None else sender.delivery(request, data)
        if delivery is None:
            return _answer(400, "the call is not a JSON object with an event id")
        event, problems = _native.check(shape, json.dumps(_named(data, shape)))
        if problems:
            return _answer(422, "; ".join(f"{field}: {message}" for field, message in problems))
        keys = [_key(path, "id", delivery.id.encode())]
        if not sender.signed_id:
            keys.append(_key(path, "body", request.body))
        args: list[Any] = [None] * (1 if delivery_at is None else 2)
        args[event_at] = event
        if delivery_at is not None:
            args[delivery_at] = delivery
        return await _once(graph.values[db_node], keys, bound, args)

    _check_secrets(graph, sender_node, where)
    pruning.note(graph, db_node, sender_node)
    call: Callable = batch.handler(handle, where, None, True, False)
    if graph.events is not None:
        from vector2.core.plan import _event_context

        call = _event_context(call, graph.events, where, False)
    limit = vars(cls).get(UNIT_LIMIT)
    rate = mark.rate
    if rate is None and (graph.policy is None or graph.policy.access._rate is None):
        rate = DEFAULT_RATE
    return replace(raw_route("POST", path, call, is_async=True), name=where, rate=rate,
                   gate=None if limit is None else (list(graph.units).index(cls), limit))


async def _once(db: Db, keys: list[str], handler: Callable, args: list[Any]) -> Reply:
    claimed = False
    try:
        async with db.transaction():
            # First: a second delivery waits here, or fails, before the handler runs.
            for one in keys:
                await db.add(WebhookReceipt(id=one))
            claimed = True
            await handler(*args)
    except Conflict as error:
        if claimed and not isinstance(error, Contended):
            raise  # about the app's own rows
        # Only a receipt that is committed says that the event was handled.
        for one in keys:
            if await db.find(WebhookReceipt, one, fresh=True) is not None:
                return Reply(200)
        return _answer(503, "the event is being handled. Send it again later")
    return Reply(200)


def _parameters(handler: Callable, where: str) -> tuple[Shape, int, int | None]:
    """The shape of the event, and the places of the event and the `Delivery`."""
    if not inspect.iscoroutinefunction(handler):
        raise StartupError(f"{where}: a @webhook method is an async def")
    found = hints(handler, where)
    params = list(inspect.signature(handler).parameters)[1:]
    events = [name for name in params if found.get(name) is not Delivery]
    if len(events) != 1 or len(params) > 2 or events[0] not in found:
        raise StartupError(f"{where} takes the event as a dataclass, and may take delivery: Delivery")
    if found.get("return") is not type(None):
        raise StartupError(f"{where} returns None: the sender only reads the status")
    shape = shape_of(found[events[0]], f"{where}({events[0]})")
    if shape.kind != "object":
        raise StartupError(f"{where}({events[0]}) needs a dataclass")
    event_at = params.index(events[0])
    return shape, event_at, 1 - event_at if len(params) == 2 else None


def _check_secrets(graph: Graph, node: Any, where: str) -> None:
    sender = graph.values[node]
    for secret in (sender.secret, sender.old_secret):
        if secret is not None and len(secret.reveal().encode()) < MIN_SECRET:
            raise StartupError(f"{where}: a secret of {type(sender).__name__} needs at least {MIN_SECRET} characters")


def _json_object(body: bytes) -> dict[str, Any] | None:
    try:
        found = json.loads(body)
    except (ValueError, RecursionError):
        return None
    return found if isinstance(found, dict) else None


def _named(value: Any, shape: Shape) -> Any:
    """Only what the dataclass names. A sender adds fields at any time."""
    if shape.kind == "object" and isinstance(value, dict):
        return {f.name: _named(value[f.name], f.shape) for f in shape.fields if f.name in value}
    if shape.kind == "list" and isinstance(value, list):
        return [_named(item, shape.item) for item in value]
    if shape.kind == "union" and isinstance(value, dict | list):
        kind = "object" if isinstance(value, dict) else "list"
        return next((_named(value, one) for one in shape.members if one.kind == kind), value)
    return value


def _key(path: str, what: str, value: bytes) -> str:
    return hashlib.sha256(f"{path}\0{what}\0".encode() + value).hexdigest()


def _answer(status: int, message: str) -> Reply:
    return Reply.json({"error": {"code": "E_WEBHOOK", "message": message}}, status=status)
