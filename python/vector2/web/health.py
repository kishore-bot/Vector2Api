"""`/live` and `/ready` for load balancers and orchestrators. Off until the unit is in the app:

    @provider
    class Database(HealthCheck):
        name = "database"
        db: Db

        async def check(self) -> bool:
            await self.db.count(Order)
            return True

    app = App(HealthRoutes, Orders)

`/live` says that the process answers and asks nothing. `/ready` asks every
`HealthCheck` at the same time and answers 503 when one says no.
"""

import asyncio
import logging
from dataclasses import dataclass
from typing import Annotated

from vector2.config.settings import settings
from vector2.core.reply import Reply
from vector2.core.unit import Range, query, unit

log = logging.getLogger(__name__)


class HealthCheck:
    """One thing that the app needs. A `@provider` class of this kind is asked by `/ready`."""

    name: str = ""

    async def check(self) -> bool:
        raise NotImplementedError


@settings("health")
class HealthSettings:
    # Seconds for each check. A slower one counts as failed.
    timeout: Annotated[float, Range(0.05, 60)] = 2.0


@dataclass(frozen=True)
class Alive:
    ok: bool = True


@dataclass(frozen=True)
class CheckResult:
    name: str
    ok: bool


@dataclass(frozen=True)
class Readiness:
    """What `/ready` answers. It names the checks and nothing about why one failed."""

    ok: bool
    checks: list[CheckResult]


async def _ask(check: HealthCheck, limit: float) -> CheckResult:
    name = check.name or type(check).__name__
    ok = False
    try:
        async with asyncio.timeout(limit):
            ok = await check.check() is True
    except Exception:  # noqa: BLE001 - any failure means "not ready"
        log.warning("health check %s failed", name, exc_info=True)
    return CheckResult(name, ok)


@unit(path="/")
class HealthRoutes:
    checks: list[HealthCheck]
    limits: HealthSettings

    @query(path="/live", public=True, essential=True)
    def live(self) -> Alive:
        return Alive()

    @query(path="/ready", public=True)
    async def ready(self) -> Readiness:
        results = await asyncio.gather(*(_ask(check, self.limits.timeout) for check in self.checks))
        found = Readiness(all(result.ok for result in results), list(results))
        return found if found.ok else Reply.json(found, status=503)
