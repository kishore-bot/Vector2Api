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
`HealthCheck` at the same time and answers 503 when one says no. Both answer
`{"ok": ...}` and nothing else; the log names the check that failed.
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
class Health:
    """What both routes answer. Why it is not ready goes to the log, never to the caller."""

    ok: bool


async def _ask(check: HealthCheck, limit: float) -> bool:
    name = check.name or type(check).__name__
    try:
        async with asyncio.timeout(limit):
            if await check.check() is True:
                return True
        log.warning("health check %s said no", name)
    except Exception:  # noqa: BLE001 - any failure means "not ready"
        log.warning("health check %s failed", name, exc_info=True)
    return False


@unit(path="/")
class HealthRoutes:
    # None is fine: then `/ready` says ok once the app has started.
    checks: list[HealthCheck] = []
    limits: HealthSettings

    @query(path="/live", public=True, essential=True)
    def live(self) -> Health:
        return Health(True)

    @query(path="/ready", public=True)
    async def ready(self) -> Reply:
        results = await asyncio.gather(*(_ask(check, self.limits.timeout) for check in self.checks))
        ok = all(results)
        return Reply.json(Health(ok), status=200 if ok else 503)
