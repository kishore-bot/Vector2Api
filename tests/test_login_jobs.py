"""A job runs for who started it, and never with more rights than an API key had."""

from dataclasses import dataclass

from test_login import PASSWORD, Reader, Root
from vector2 import SIGNED_IN, Access, App, Caller, StoredRoles, command, event, job, listen, publish, unit
from vector2.config.settings import Config
from vector2.core.errors import Forbidden
from vector2.data.db import open_db
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.data import batch
from vector2.login import Login, Membership, SignIn, User
from vector2.login.stored import MODELS
from vector2.testing import TestApp

SEEN: list[tuple[str, str, str]] = []


@event
@dataclass
class Asked:
    user: str


@unit
class Later:
    publishes = (Asked,)
    access: Access

    @command(path="/", allow=SIGNED_IN)
    async def ask(self, user: str) -> None:
        await self.promote.later(user)
        await publish(Asked(user))

    @job(retries=0)
    async def promote(self, user: str) -> None:
        await self._try("job", user)

    @listen(Asked, retries=0)
    async def asked(self, event: Asked) -> None:
        await self._try("listener", event.user)

    async def _try(self, where: str, user: str) -> None:
        caller: Caller = batch.request().caller
        try:
            await self.access.give(user, "reader")
            SEEN.append((where, caller.user_id, "gave"))
        except Forbidden:
            SEEN.append((where, caller.user_id, "refused"))


class FirstIsAdmin(Membership):
    access: Access

    async def joined(self, user: User) -> None:
        await self.access.first_admin(user.tenant, user.id, Root)


async def test_a_job_of_a_key_has_no_rights_of_the_owners_roles(database):
    SEEN.clear()
    async with open_db(Config({"database": database}).database) as db:
        for sql in (KEYS_TABLE, *JOB_DDL):
            await db._run(sql, [])
        await db.create_tables(*MODELS, *StoredRoles.models)
    app = App(SignIn, Later, config={"database": database}, provide=[
        Access(roles=[Reader, Root], stored=StoredRoles()), FirstIsAdmin,
        Login(sign_up=True, tenant="acme", api_keys=True)])
    async with TestApp(app) as go:
        async def ok(name, token=None, data=None, **values):
            reply = await go.call(name, values, token=token, **({} if data is None else {"data": data}))
            assert reply.status in (200, 204), (name, reply.body)
            return reply.json if reply.body else None

        ann = (await ok("SignIn.sign_up", data={"username": "ann", "password": PASSWORD}))["access_token"]
        me = (await ok("SignIn.me", ann))["id"]
        key = (await ok("SignIn.create_key", ann, {"name": "k", "password": PASSWORD}))["key"]
        for token, expected in ((key, "refused"), (ann, "gave")):
            SEEN.clear()
            await ok("Later.ask", token, user="bob")
            assert await go.run_due_jobs() == 2
            assert sorted(SEEN) == [("job", me, expected), ("listener", me, expected)]
