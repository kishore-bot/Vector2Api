"""AI agents inside the app, which use named routes as tools: the module `agents`.

    @unit
    class Help:
        @agent("Help the customer with their orders.", tools=["Orders.get", "Orders.cancel"])
        async def ask(self, question: str) -> Agent:
            \"\"\"Answers and acts for the signed-in customer.\"\"\"

        @query
        async def approvals(self, agents: Inject[Agents]) -> list[Agent]:
            return await agents.waiting()

        @command
        async def approve(self, run: str, approval: str, agents: Inject[Agents]) -> Agent:
            return await agents.approve(run, approval)

An agent has the rights of its user and only the tools it names. `Orders.cancel`
changes something, so the run stops with `waiting` until a yes for exactly those
arguments. Do not name the routes that approve as tools.

Declarations only. The loop, the checks, the limits and the storage are in Rust.
"""

from datetime import UTC, datetime, timedelta

from vector2 import _engine, _loop
from vector2.agents._mark import agent, answer_of
from vector2.agents._types import Agent, Memory, Note, State, Step, Usage, Waiting

__all__ = ["Agent", "Agents", "Memory", "Note", "State", "Step", "Usage", "Waiting", "agent"]


async def _ask(service: str, *args: object) -> object:
    return await _engine.module_ask(service, (_loop.asker.get(), *args), None, "")


def _note(cell: list) -> Note:
    """`[id, text, made, expires]`, the times in microseconds since 1970."""
    note, text, made, expires = cell
    start = datetime(1970, 1, 1, tzinfo=UTC)
    return Note(note, text, start + timedelta(microseconds=made), start + timedelta(microseconds=expires))


class Agents:
    """The runs and notes of the caller, injected by the app as a typed attribute or parameter."""

    async def get(self, run: str) -> Agent:
        return answer_of(await _ask("agents.get/1", run))

    async def waiting(self) -> list[Agent]:
        """The runs that wait for a yes: the caller's own, or the tenant's for a
        caller with the permission `[agents] approve`."""
        return [answer_of(cell) for cell in await _ask("agents.waiting/1")]

    async def unfinished(self) -> list[Agent]:
        """The caller's runs that have not ended, also those whose answer never
        arrived: the server stopped or the request ran out of time."""
        return [answer_of(cell) for cell in await _ask("agents.unfinished/1")]

    async def approve(self, run: str, approval: str) -> Agent:
        """Yes to the call that `waiting.approval` names. It counts once and ends
        after `[agents] approval_minutes`. The run of the caller goes on at once;
        the run of another user goes on when that user calls `resume`."""
        return answer_of(await _ask("agents.decide/1", run, approval, True))

    async def reject(self, run: str, approval: str) -> Agent:
        """No to the call. The model is told, and nothing is done."""
        return answer_of(await _ask("agents.decide/1", run, approval, False))

    async def resume(self, run: str) -> Agent:
        """Goes on with a stored run, with the rights the caller has now: after a
        yes of another person, or after a restart of the server."""
        return answer_of(await _ask("agents.resume/1", run))

    async def forget(self, run: str) -> None:
        """Removes a run of the caller that has ended, with its question, arguments
        and results. Old runs are removed by themselves after `[agents] keep`."""
        await _ask("agents.forget/1", run)

    async def stop(self, run: str) -> bool:
        """Ends a run of the caller. A tool that runs now is not undone."""
        return await _ask("agents.stop/1", run)

    async def remember(self, text: str, days: int | None = None) -> Note:
        """Keeps a note about the caller, of at most 2048 bytes, for `days` (1 to 365,
        else `[agents] memory_days`). Passwords, keys and tokens are refused."""
        return _note(await _ask("agents.remember/1", text, days))

    async def notes(self) -> list[Note]:
        """Every note of the caller, the newest first."""
        return [_note(cell) for cell in await _ask("agents.notes/1")]

    async def forget_note(self, note: str) -> bool:
        """Removes one note of the caller. False: the caller has no such note."""
        return await _ask("agents.forget_note/1", note)

    async def forget_notes(self) -> int:
        """Removes every note of the caller and says how many."""
        return await _ask("agents.forget_notes/1")
