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
_FEATURE_BYTES = 128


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
    # Cache writes, priced by Llm. The ledger stores them in written_tokens (v2).
    written: int = 0

    def __post_init__(self) -> None:
        for value in astuple(self):
            _integer(value, _MAX_AMOUNT)


@dataclass(frozen=True, slots=True)
class AlertPolicy:
    """When to warn about spend. `budget_share` is a fraction of the tenant's daily or monthly
    budget (0 turns it off). `spike_factor` is how many times the average 15-minute spend of the
    last day the latest 15 minutes must reach (0 turns it off)."""

    budget_share: float = 0.8
    spike_factor: float = 3.0

    def __post_init__(self) -> None:
        if type(self.budget_share) not in (int, float) or not 0 <= self.budget_share <= 1:
            raise ValueError("Set the budget warning share from 0 to 1.")
        if type(self.spike_factor) not in (int, float) or not 0 <= self.spike_factor <= 1000:
            raise ValueError("Set the spike warning factor from 0 to 1000.")


@dataclass(frozen=True, slots=True)
class Alert:
    """A spend warning, given once per window. It holds no user or message content."""

    tenant: str
    kind: Literal["budget_daily", "budget_monthly", "spike"]
    window: str
    observed: int
    threshold: int


@dataclass(frozen=True, slots=True)
class Reservation:
    """A handle to settle one admitted call."""

    tenant: str = field(repr=False)
    user: str = field(repr=False)
    digest: str = field(repr=False)
    fence: str = field(repr=False)


def schema_sql(*, upgrade: bool = False) -> str:
    """Return the PostgreSQL migration. A fresh install gets v1 then v2. `upgrade` gives only the
    v1 to v2 step, for a database that already has the 0.2.0 schema."""
    resources = files("vector2.ai")
    step = resources.joinpath("ledger_upgrade_v2.sql").read_text(encoding="utf-8")
    if upgrade:
        return step
    return resources.joinpath("ledger_schema.sql").read_text(encoding="utf-8") + "\n" + step


class Ledger:
    """Commit accounting independently of the application's transaction."""

    def __init__(self, db: Db):
        self._db = db

    async def reserve(
        self, tenant: str, user: str, key: str, provider: str, model: str, estimate: Usage, *,
        tenant_quota: Quota, user_quota: Quota, lease: int = 300, request_id: str | None = None,
        feature: str = "",
    ) -> Reservation:
        """Reserve worst-case usage before dispatching to the provider. `feature` names the
        operation that made the call, for the usage report. It is not used for admission."""
        for value in (tenant, user, provider, model):
            _identifier(value)
        if type(feature) is not str or len(feature.encode("utf-8")) > _FEATURE_BYTES or "\0" in feature:
            raise Invalid("Name the AI feature in at most 128 bytes.")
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
            "$8::bigint[], $9::bigint[], $10::bigint[], $11::bigint, $12) AS decision",
            [tenant, user, digest, fence, provider, model, request_id, list(astuple(estimate))[:5],
             list(astuple(tenant_quota)), list(astuple(user_quota)), lease, feature],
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
             status, list(astuple(usage)) if usage is not None else None],
            alone=True, internal=True,
        )

    async def warnings(self, tenant: str, *, daily_limit: int, monthly_limit: int,
                       policy: AlertPolicy, check_spike: bool = False) -> list[Alert]:
        """Record the spend warnings that are due now. Each window is returned to one caller only.

        The database inserts each warning once; concurrent workers race on that insert, so the
        loser gets nothing back."""
        _identifier(tenant)
        _integer(daily_limit, _MAX_AMOUNT)
        _integer(monthly_limit, _MAX_AMOUNT)
        rows, _ = await self._db._run(
            "SELECT alert_kind, alert_window, alert_observed, alert_threshold FROM vector2_ai.warn("
            "$1, clock_timestamp(), $2, $3, $4::numeric, $5::numeric, $6::boolean)",
            [tenant, daily_limit, monthly_limit, policy.budget_share, policy.spike_factor, check_spike],
            alone=True, internal=True,
        )
        return [Alert(tenant, row["alert_kind"], row["alert_window"], int(row["alert_observed"]),
                      int(row["alert_threshold"])) for row in rows]
