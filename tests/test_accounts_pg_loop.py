"""Password hashing of `PgAccounts` does not run on the event loop."""

import contextlib
import threading

from vector2.accounts import passwords
from vector2.accounts.pg import PgAccounts
from vector2.core.errors import Forbidden
from vector2.web.sessions import Sessions


class Db:
    """Answers as if the account exists and every write worked."""

    @contextlib.asynccontextmanager
    async def transaction(self):
        yield

    async def _run(self, sql, values):
        if sql.startswith("SELECT username, password_hash"):
            return [{"username": "ana", "password_hash": "h", "epoch": 0, "created": 0.0}], None
        if sql.startswith("DELETE FROM vector2_auth.reset_tokens WHERE namespace = $1 AND token_hash"):
            return [{"username": "ana", "expires": 1e12}], None
        if sql.startswith("INSERT INTO vector2_auth.accounts"):
            return [{"username": "ana"}], None
        return [], None


async def test_no_hashing_on_the_event_loop(monkeypatch):
    on_loop, loop = [], threading.current_thread()

    def recorded(name, answer):
        def call(*args):
            if threading.current_thread() is loop:
                on_loop.append(name)
            return answer

        monkeypatch.setattr(passwords, name, call)

    recorded("hash_password", "h")
    recorded("verify_password", True)
    recorded("dummy_hash", "h")
    accounts = PgAccounts(Db(), Sessions(b"k" * 32), namespace="n")
    await accounts.register("ana", "a long password 123")
    await accounts.login("ana", "a long password 123")
    with contextlib.suppress(Forbidden):
        await accounts.login("", "x")
    await accounts.change_password("ana", "a long password 123", "another long one 456")
    await accounts.reset_password("token", "another long one 456")
    assert on_loop == []
