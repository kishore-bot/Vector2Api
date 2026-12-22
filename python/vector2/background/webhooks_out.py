"""Outgoing webhooks: subscriptions, signed deliveries, and retries through the job queue.

Publishing stores the body in the deliveries table and enqueues one job per
delivery. The job payload holds only the delivery id, because job payloads are
capped at 64 KB. `deliver_once` claims one due job, posts the body through the
P57 outbound client (SSRF-checked, one attempt per call), and records the
result. Failures are retried with backoff by the job queue and dead-letter
after the retry budget.

Each request carries `Vector-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256>`
over `"<t>.<body>"`, plus `Vector-Delivery` for deduplication. Delivery is
at-least-once, so receivers must dedupe on `Vector-Delivery`. A receiver calls
`verify` with its replay window.
"""

import hashlib
import hmac
import json
from collections.abc import Mapping
from urllib.parse import urlsplit
from uuid import uuid4

from vector2.background.schema import DELIVERIES, SUBSCRIPTIONS
from vector2.config.secret import Secret
from vector2.core.errors import Invalid, NotFound, StartupError
from vector2.jobs.store import JobStore
from vector2.web.client import Client, OutboundError

SIGNATURE_HEADER = "Vector-Signature"
DELIVER = "vector2.webhook.deliver"
PAYLOAD_SCHEMA = "webhook.v1"
REPLAY_SECONDS = 300
WEBHOOK_RETRIES = 5
MAX_BODY = 65536
_MAX_BACKOFF = 3600


def _key(secret: str | bytes | Secret) -> bytes:
    if isinstance(secret, Secret):
        secret = secret.reveal()
    return secret.encode("utf-8") if isinstance(secret, str) else secret


def _digest(secret, timestamp: int, body: bytes) -> str:
    return hmac.new(_key(secret), f"{timestamp}.".encode() + body, hashlib.sha256).hexdigest()


def sign(secret: str | bytes | Secret, timestamp: int, body: bytes) -> str:
    """The value of the Vector-Signature header for this body and time."""
    return f"t={timestamp},v1={_digest(secret, timestamp, body)}"


def verify(secret: str | bytes | Secret, header: str, body: bytes, *, now: int,
           tolerance: int = REPLAY_SECONDS) -> bool:
    """True when the signature matches and the timestamp is inside the replay window."""
    fields = dict(part.split("=", 1) for part in header.split(",") if "=" in part)
    try:
        timestamp = int(fields["t"])
    except (KeyError, ValueError):
        return False
    if abs(now - timestamp) > tolerance:
        return False
    expected = _digest(secret, timestamp, body)
    return hmac.compare_digest(fields.get("v1", "").encode(), expected.encode())


def _check_url(url: str) -> None:
    try:
        parts = urlsplit(url)
        parts.port  # raises ValueError for a bad port
    except ValueError as error:
        raise Invalid("the webhook URL is not valid") from error
    if parts.scheme not in ("http", "https") or not parts.hostname:
        raise Invalid("a webhook URL must be an http or https URL with a host")
    if parts.username is not None or parts.password is not None or len(url) > 2048:
        raise Invalid("a webhook URL must be up to 2048 characters and carry no user name or password")


def _delivery_id(payload: str) -> str | None:
    try:
        value = json.loads(payload)["delivery"]
    except (ValueError, KeyError, TypeError):
        return None
    return value if type(value) is str and 1 <= len(value) <= 64 else None


def _secret_name(tenant: str, subscription_id: str) -> str:
    """The name that binds a sealed secret to its row, so a copy in another row does not open."""
    return f"webhook.{tenant}.{subscription_id}"


async def subscribe(db, tenant: str, event: str, url: str, secret: str | Secret, *, vault) -> str:
    """Add an active subscription and return its id. The secret must be 16 to 512 characters.
    It is stored sealed with `vault` (a `vector2.config.vault.Vault`), never in clear text."""
    if type(event) is not str or not 1 <= len(event) <= 256:
        raise Invalid("an event name must be text of 1 to 256 characters")
    _check_url(url)
    text = secret.reveal() if isinstance(secret, Secret) else secret
    if type(text) is not str or not 16 <= len(text) <= 512:
        raise Invalid("a webhook secret must be text of 16 to 512 characters")
    subscription_id = str(uuid4())
    sealed = vault.seal_value(_secret_name(tenant, subscription_id), text)
    await db._run(
        f"INSERT INTO {SUBSCRIPTIONS} (id, tenant, event, url, secret) VALUES ($1, $2, $3, $4, $5)",
        [subscription_id, tenant, event, url, sealed], internal=True,
    )
    return subscription_id


async def unsubscribe(db, tenant: str, subscription_id: str) -> None:
    """Stop new deliveries to a subscription. Deliveries already queued are not sent."""
    rows, _ = await db._run(
        f"UPDATE {SUBSCRIPTIONS} SET active = false WHERE id = $1 AND tenant = $2 RETURNING id",
        [subscription_id, tenant], internal=True,
    )
    if not rows:
        raise NotFound("no such subscription in this tenant")


async def publish(db, store: JobStore, tenant: str, event: str, body: Mapping) -> int:
    """Queue one delivery per active subscription of the event. Returns how many."""
    text = json.dumps(dict(body), sort_keys=True, separators=(",", ":"))
    if len(text.encode("utf-8")) > MAX_BODY:
        raise Invalid("a webhook body is larger than 65536 bytes")
    async with db.transaction():
        rows, _ = await db._run(
            f"INSERT INTO {DELIVERIES} (id, tenant, subscription_id, event, body, state) "
            f"SELECT gen_random_uuid()::text, s.tenant, s.id, $2, $3, 'pending' "
            f"FROM {SUBSCRIPTIONS} AS s WHERE s.tenant = $1 AND s.event = $2 AND s.active RETURNING id",
            [tenant, event, text], internal=True,
        )
        for row in rows:
            await store.enqueue(DELIVER, PAYLOAD_SCHEMA, json.dumps({"delivery": row["id"]}),
                                tenant=tenant, retries=WEBHOOK_RETRIES, priority=0)
    return len(rows)


def _backoff(attempt: int) -> float:
    return float(min(_MAX_BACKOFF, 5 * 2 ** attempt))


async def deliver_once(db, store: JobStore, client: Client, *, vault, offset: float = 0.0,
                       lease_seconds: float = 30.0) -> str | None:
    """Claim one due delivery job, send it, and record the result. `vault` opens the sealed secret.

    Returns "done", "pending" (will retry), "dead", or None when no job is due."""
    claim = await store.claim([DELIVER], lease_seconds, offset=offset)
    if claim is None:
        return None
    delivery_id = _delivery_id(claim.payload)
    row = await _load(db, claim.tenant, delivery_id) if delivery_id else None
    if row is None or row["state"] != "pending":
        async with db.transaction():
            if row is None:
                await store.fail(claim, error=("WebhookMissing", "E_WEBHOOK", "<webhook>"), delay=None, offset=offset)
            else:
                await store.done(claim, offset=offset)
        return None if row is None else row["state"]
    if not row["active"]:
        await _mark(db, delivery_id, "dead", None, "subscription inactive")
        async with db.transaction():
            await store.done(claim, offset=offset)
        return "dead"
    try:
        secret = vault.open_value(_secret_name(claim.tenant, row["subscription_id"]), row["secret"])
    except StartupError:
        # A row from before sealing (clear text) or sealed for another row. Never send with it.
        await _mark(db, delivery_id, "dead", None, "the webhook secret cannot be opened")
        async with db.transaction():
            await store.done(claim, offset=offset)
        return "dead"
    body = row["body"].encode("utf-8")
    headers = {
        "Content-Type": "application/json",
        SIGNATURE_HEADER: sign(secret, await _epoch(db), body),
        "Vector-Event": row["event"],
        "Vector-Delivery": delivery_id,
    }
    status, error = None, None
    try:
        reply = await client.request("POST", row["url"], headers=headers, body=body)
        status = reply.status
        if not 200 <= reply.status < 300:
            error = f"HTTP {reply.status}"
    except OutboundError as failure:
        error = type(failure).__name__
    if error is None:
        await _mark(db, delivery_id, "done", status, None)
        async with db.transaction():
            await store.done(claim, offset=offset)
        return "done"
    final = claim.attempt > claim.retries
    await _mark(db, delivery_id, "dead" if final else "pending", status, error)
    async with db.transaction():
        await store.fail(claim, error=("WebhookFailed", "E_WEBHOOK", "<webhook>"),
                         delay=None if final else _backoff(claim.attempt), offset=offset)
    return "dead" if final else "pending"


async def _load(db, tenant: str, delivery_id: str) -> dict | None:
    rows, _ = await db._run(
        f"SELECT d.id, d.event, d.body, d.state, s.id AS subscription_id, s.url, s.secret, s.active "
        f"FROM {DELIVERIES} AS d JOIN {SUBSCRIPTIONS} AS s ON s.id = d.subscription_id "
        "WHERE d.id = $1 AND d.tenant = $2",
        [delivery_id, tenant], internal=True,
    )
    return rows[0] if rows else None


async def _mark(db, delivery_id: str, state: str, status: int | None, error: str | None) -> None:
    await db._run(
        f"UPDATE {DELIVERIES} SET state = $2, attempts = attempts + 1, last_status = $3, "
        "last_error = $4, finished = clock_timestamp() WHERE id = $1",
        [delivery_id, state, status, error[:512] if error else None], internal=True,
    )


async def _epoch(db) -> int:
    rows, _ = await db._run("SELECT extract(epoch FROM clock_timestamp())::bigint AS now", [], internal=True)
    return rows[0]["now"]
