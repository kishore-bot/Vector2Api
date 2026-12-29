"""One call to reach a user, in the ways the user chose: "site" (a row that the
website shows), "mail", "webhook", "sms" and "push". Declarations only: the module
`notify`, in Rust, does the work.

    await self.notifier.send(user_id, "order.shipped", "On its way", text, address=email)

In a `@command` all of it is stored in its transaction, and mail, SMS and push
go out after it. The settings are `[notify]` of vector.toml, see docs/notify.md.

The module works on the `user` that the app passes: take it from the verified
caller, not from the request.
"""

from collections.abc import Sequence
from dataclasses import dataclass

from vector2 import _loop
from vector2._engine import module_ask
from vector2.db import context

__all__ = ["Notification", "Notifier", "Refused", "Result"]


@dataclass(frozen=True, slots=True)
class Result:
    """`state` is "sent", "again" (this key was sent before) or "limited" (the
    user has the most for this hour, or the tenant of its SMS or push). Only "sent" did
    something."""

    id: str | None
    state: str


@dataclass(frozen=True, slots=True)
class Notification:
    id: str
    kind: str
    title: str
    text: str
    seen: bool
    made: int


@dataclass(frozen=True, slots=True)
class Refused:
    """A number or a device that the provider refused for good: remove it.
    `reason` is "bad_number", "unsubscribed", "unregistered" or "bad_token"."""

    id: str
    way: str
    receiver: str
    reason: str
    made: int


class Notifier:
    """Ask for it by type. Where there is no request (a job, a command of the
    command line), pass `tenant=`."""

    async def _ask(self, service: str, tenant: str | None, *values):
        return await module_ask(f"notify.{service}/1", (_loop.asker.get(), tenant, *values), None, "")

    async def send(
        self, user: str, kind: str, title: str, text: str, *,
        address: str | None = None, key: str | None = None, tenant: str | None = None,
        phone: str | None = None, devices: Sequence[str] | None = None,
    ) -> Result:
        """`address`: the mail address of the user, needed when the user gets mail.
        `phone` (E.164, such as `+15005550006`) is needed for SMS, `devices` (at
        most 10 device tokens, may be empty) for push.
        `key`: two sends with the same key notify once."""
        scope = context.current.get()
        if scope is not None and scope.writes is False:
            raise RuntimeError("notify.send is not allowed in a @query, which only reads. Use a @command.")
        entry = await module_ask("notify.open/1", (), None, "")
        transaction = await context.transaction(entry)
        try:
            found = None if devices is None else list(devices)
            return Result(*await self._ask(
                "send", tenant, transaction, user, kind, title, text, address, key, phone, found))
        except BaseException:
            # A part may be written: the command must not commit it.
            if transaction is not None:
                context.current.get().failed = True
            raise

    # Tells the engine that this class calls a module: a handler that uses it runs
    # in the scope of the modules, so `send` joins the transaction of a `@command`.
    send.__vector_direct__ = None

    async def choose(self, user: str, kind: str, ways: Sequence[str], *, tenant: str | None = None) -> None:
        """The ways of this user for this kind. An empty list silences it."""
        await self._ask("choose", tenant, user, kind, list(ways))

    async def choice(self, user: str, kind: str, *, tenant: str | None = None) -> list[str]:
        return await self._ask("choice", tenant, user, kind)

    async def inbox(self, user: str, *, limit: int = 20, tenant: str | None = None) -> list[Notification]:
        """What the website shows, newest first."""
        return [Notification(*row) for row in await self._ask("inbox", tenant, user, limit)]

    async def refused(self, user: str, *, limit: int = 20, tenant: str | None = None) -> list[Refused]:
        """Numbers and devices of this user that never work again, newest first."""
        return [Refused(*row) for row in await self._ask("refused", tenant, user, limit)]

    async def read(self, user: str, id: str, *, tenant: str | None = None) -> bool:
        return await self._ask("read", tenant, user, id)
