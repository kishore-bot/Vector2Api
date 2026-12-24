"""PostgreSQL admission and accounting for model calls."""

from dataclasses import astuple, dataclass, field
from hashlib import sha256
from importlib.resources import files
from typing import Literal
from uuid import uuid4

from vector2.core.errors import Conflict, Invalid, VectorError
from vector2.data.db import Db


_MAX_AMOUNT = 10**15
Status = Literal["succeeded", "failed", "cancelled", "uncertain"]


class QuotaExceeded(VectorError):
    """The caller or tenant reached a configured quota."""

    status = 429
    code = "E_AI_QUOTA"


class SpendLimit(QuotaExceeded):
    """Admission stopped at a spending limit."""

    code = "E_AI_SPEND"


class DuplicateRequest(Conflict):
    """The idempotency key already identifies a reservation."""

    code = "E_AI_DUPLICATE"


def _integer(value: int, maximum: int) -> None:
    if type(value) is not int or not 0 <= value <= maximum:
        raise Invalid("Use nonnegative integers within the AI accounting limits.")


def _identifier(value: str, maximum: int = 256) -> bytes:
    if type(value) is str and 0 < len(value) <= maximum and "\0" not in value:
        try:
            encoded = value.encode("utf-8")
        except UnicodeEncodeError:
            pass
        else:
            if len(encoded) <= maximum:
                return encoded
    raise Invalid("Supply a nonempty AI identifier within its UTF-8 byte limit.")


@dataclass(frozen=True, slots=True)
class Quota:
    """Tenant or user limits, with rolling minute requests and input plus output tokens."""

    requests_per_minute: int = 60
    tokens: int = 32_768
    parallel: int = 4
    daily_cost: int = 1_000_000
    monthly_cost: int = 10_000_000
    breaker_cost: int = 10_000_000

    def __post_init__(self) -> None:
        _integer(self.requests_per_minute, 10_000)
        _integer(self.parallel, 1024)
        for value in (self.tokens, self.daily_cost, self.monthly_cost, self.breaker_cost):
            _integer(value, _MAX_AMOUNT)


@dataclass(frozen=True, slots=True)
class Usage:
    """Token counts and estimated cost in integer micro-units."""

    input: int = 0
    output: int = 0
    cached: int = 0
    reasoning: int = 0
    cost: int = 0
    # Cache writes, priced by Llm. The ledger stores only the five columns above.
    written: int = 0

    def __post_init__(self) -> None:
        for value in astuple(self):
            _integer(value, _MAX_AMOUNT)


@dataclass(frozen=True, slots=True)
class Reservation:
    """A handle to settle one admitted call."""

    tenant: str = field(repr=False)
    user: str = field(repr=False)
    digest: str = field(repr=False)
    fence: str = field(repr=False)


def schema_sql() -> str:
    """Return the PostgreSQL migration for offline review and deployment."""
    return files("vector2.ai").joinpath("ledger_schema.sql").read_text(encoding="utf-8")


class Ledger:
    """Commit accounting independently of the application's transaction."""

    def __init__(self, db: Db):
        self._db = db

    async def reserve(
        self, tenant: str, user: str, key: str, provider: str, model: str, estimate: Usage, *,
        tenant_quota: Quota, user_quota: Quota, lease: int = 300, request_id: str | None = None,
    ) -> Reservation:
        """Reserve worst-case usage before dispatching to the provider."""
        for value in (tenant, user, provider, model):
            _identifier(value)
        digest = sha256(_identifier(key)).hexdigest()
        fence = uuid4().hex
        request_id = fence if request_id is None else request_id
        _identifier(request_id, 128)
        _integer(lease, 300)
        if not lease:
            raise Invalid("Use an AI reservation lease from 1 to 300 seconds.")
        if not isinstance(estimate, Usage) or not all(isinstance(q, Quota) for q in (tenant_quota, user_quota)):
            raise Invalid("Supply typed AI usage and tenant and user quotas.")
        rows, _ = await self._db._run(
            "SELECT vector2_ai.reserve($1, $2, $3, $4, $5, $6, $7, "
            "$8::bigint[], $9::bigint[], $10::bigint[], $11::bigint) AS decision",
            [tenant, user, digest, fence, provider, model, request_id, list(astuple(estimate))[:5],
             list(astuple(tenant_quota)), list(astuple(user_quota)), lease],
            alone=True, internal=True,
        )
        match rows[0]["decision"]:
            case "admitted":
                return Reservation(tenant, user, digest, fence)
            case "duplicate":
                raise DuplicateRequest("This AI call already has a reservation. Use a new key for a new call.")
            case "spend":
                raise SpendLimit("The AI spending limit has been reached. Wait for the budget reset.")
            case _:
                raise QuotaExceeded("The AI quota has been reached. Reduce the token budget or retry later.")

    async def settle(
        self, reservation: Reservation, usage: Usage | None = None, *, status: Status = "succeeded",
    ) -> None:
        """Replace the estimate once, or charge it conservatively when usage is unknown."""
        if status not in ("succeeded", "failed", "cancelled", "uncertain"):
            raise Invalid("Supply a recognized AI settlement status.")
        if not isinstance(reservation, Reservation) or (usage is not None and not isinstance(usage, Usage)):
            raise Invalid("Supply a valid AI reservation and usage.")
        if usage is None and status == "failed":
            usage = Usage()
        await self._db._run(
            "SELECT vector2_ai.settle($1, $2, $3, $4, $5, $6::bigint[])",
            [reservation.tenant, reservation.user, reservation.digest, reservation.fence,
             status, list(astuple(usage))[:5] if usage is not None else None],
            alone=True, internal=True,
        )
