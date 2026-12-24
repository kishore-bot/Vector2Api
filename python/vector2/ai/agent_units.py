"""Typed operations for paused agent runs and the audit log. An app adds them explicitly.

    AgentRuns = agent_units(Desk.help, approver="desk:review", audit="desk:audit")
    app = App(Desk, AgentRuns, ...)

Operations (under `/agent-runs` by default):

- `GET  /waiting`                 approvals waiting in the caller's tenant (`approver`). Shows the arguments.
- `POST /{run}/approve?step=n`    approve one call (`approver`). The approver may not be the run's owner,
                                  unless `self_approve=True`.
- `POST /{run}/reject?step=n`     reject one call (`approver`).
- `POST /{run}/continue`          resume the run as its owner (the agent route's `allow`). Refuses a run
                                  that changed, is busy, is unapproved or expired.
- `GET  /audit?run=`              the tenant's audit rows, newest first (`audit`).

Every decision writes an audit row, and the run's owner decides nothing on their own run by default.
"""

import dataclasses

from vector2.ai.agent_route import (
    AGENT_ROUTE,
    AgentAnswer,
    AgentRoute,
    Waiting,
    continue_run,
)
from vector2.ai.agent_store import AgentStore, AuditRow
from vector2.ai.connect import Connections
from vector2.ai.gateway import AI
from vector2.core.errors import Invalid, StartupError
from vector2.core.unit import Caller, Inject, _mark, command, query, unit
from vector2.data.db import Db


@dataclasses.dataclass(frozen=True, slots=True)
class Decision:
    """The recorded decision for one approval request."""

    run: str
    step: int
    tool: str
    decision: str


def _route_of(function) -> AgentRoute:
    route = getattr(function, AGENT_ROUTE, None)
    if route is None:
        raise StartupError(
            "agent_units(...) takes an @agent_route method, such as Desk.help."
        )
    return route


def agent_units(
    function,
    *,
    approver: str,
    audit: str,
    self_approve: bool = False,
    path: str = "/agent-runs",
):
    """Build the unit of typed operations for one agent route. Its permissions are the ones named here."""
    route = _route_of(function)
    if type(approver) is not str or type(audit) is not str or not approver or not audit:
        raise StartupError("Name the approver and audit permissions as text.")
    if approver == route.allow or audit == route.allow:
        raise StartupError(
            "The approver and audit permissions must differ from the route's allow=."
        )

    @unit(path=path)
    class AgentRuns:
        @query(allow=approver, path="/waiting")
        async def waiting(self, who: Caller, db: Inject[Db]) -> list[Waiting]:
            """Approvals that wait for a reviewer in this tenant, with the arguments."""
            rows = await AgentStore(db).waiting(who.tenant)
            return [
                Waiting(
                    row.run,
                    row.step,
                    row.tool,
                    row.arguments,
                    row.expires_at.isoformat(),
                )
                for row in rows
            ]

        @command(allow=approver, path="/{run}/approve")
        async def approve(
            self, run: str, step: int, who: Caller, db: Inject[Db]
        ) -> Decision:
            """Approve one proposed tool call of a run. The approval works once, for these arguments."""
            return await _decide(
                route, AgentStore(db), who, run, step, "approved", self_approve
            )

        @command(allow=approver, path="/{run}/reject")
        async def reject(
            self, run: str, step: int, who: Caller, db: Inject[Db]
        ) -> Decision:
            """Reject one proposed tool call. The run stops when its owner continues it."""
            return await _decide(
                route, AgentStore(db), who, run, step, "rejected", self_approve
            )

        async def continue_(
            self,
            run: str,
            who: Caller,
            ai: Inject[AI],
            db: Inject[Db],
            connections: Inject[Connections],
        ) -> AgentAnswer:
            """Resume a paused run as the user who started it, after its approval."""
            return await continue_run(route, run, who, ai, AgentStore(db), connections)

        # Not a transaction: the claim must commit before the tool runs, and a refusal must keep its state.
        continue_ = _mark(
            continue_,
            "POST",
            "/{run}/continue",
            False,
            allow=route.allow,
            extra={"transactional": False, "mcp": False},
        )

        @query(allow=audit, path="/audit")
        async def audit_rows(
            self, who: Caller, db: Inject[Db], run: str = ""
        ) -> list[AuditRow]:
            """The tenant's audit rows, newest first. `run` narrows them to one run."""
            return await AgentStore(db).audit_rows(who.tenant, run=run or None)

    return AgentRuns


async def _decide(
    route: AgentRoute,
    store: AgentStore,
    who: Caller,
    run: str,
    step: int,
    decision: str,
    self_approve: bool,
) -> Decision:
    if type(step) is not int or not 1 <= step <= 1000:
        raise Invalid(
            "Give the step of the approval request, a whole number from 1 to 1000."
        )
    row = await store.decide(
        who.tenant, who.user_id, run, step, decision=decision, allow_self=self_approve
    )
    await store.audit(
        who.tenant,
        who.user_id,
        agent=route.name,
        tool=row.tool,
        outcome=decision,
        run=run,
        step=step,
        digest=row.digest,
        approver=who.user_id,
    )
    return Decision(run, step, row.tool, row.decision)


__all__ = ["Decision", "agent_units"]
