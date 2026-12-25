"""The second step of a login: a code of an authenticator app, or a recovery code.

The secret is stored encrypted and recovery codes as hashes. No code works twice."""

import binascii
import hashlib
import secrets
from collections.abc import Callable
from dataclasses import dataclass

from vector2 import _native
from vector2.core.errors import Conflict, Forbidden, NotFound
from vector2.data.db import Db
from vector2.data.select import Select
from vector2.login import codes
from vector2.login.stored import LoginRecovery, LoginTotp

RECOVERY_CODES = 10


@dataclass(frozen=True, slots=True)
class NewSecret:
    # Shown once: typed into the authenticator app, or read as a QR code from `uri`.
    secret: str
    uri: str


def _recovery_id(user_id: str, code: str) -> str:
    return hashlib.sha256(f"{user_id}:{code.strip().lower()}".encode("utf-8")).hexdigest()


class TwoStep:
    def __init__(self, db: Db, keys: list[bytes], app: str, clock: Callable[[], float]):
        """`keys`: the one that encrypts, and an older one that still opens."""
        self.db, self._keys, self._app, self._clock = db, keys, app, clock

    async def on(self, user_id: str) -> bool:
        row = await self.db.find(LoginTotp, user_id, fresh=True)
        return row is not None and row.enabled

    async def start(self, user_id: str, username: str) -> NewSecret:
        """A new secret. It counts after `confirm` with a code of it."""
        row = await self.db.find(LoginTotp, user_id, fresh=True)
        if row is not None and row.enabled:
            raise Conflict("two-step login is on already. Turn it off first")
        secret = secrets.token_bytes(20)
        sealed = _native.seal(self._keys[0], secret.hex(), f"totp:{user_id}").hex()
        if row is None:
            await self.db.add(LoginTotp(id=user_id, sealed=sealed, enabled=False, last_step=0))
        else:
            await self.db.update(row, sealed=sealed)
        return NewSecret(codes.base32(secret), codes.uri(secret, self._app, username))

    async def confirm(self, user_id: str, code: str) -> list[str]:
        """Turns it on. Returns the recovery codes, shown only now."""
        made = [secrets.token_hex(8) for _ in range(RECOVERY_CODES)]
        # Never on without its recovery codes.
        async with self.db.transaction():
            row = await self.db.find(LoginTotp, user_id, fresh=True)
            if row is None or row.enabled or not await self._use(row, code, enabled=True):
                raise Forbidden("the code is wrong")
            await self._drop_recovery(user_id)
            for each in made:
                await self.db.add(LoginRecovery(id=_recovery_id(user_id, each), user_id=user_id))
        return made

    async def check(self, user_id: str, code: str) -> bool:
        """Whether this code, or recovery code, is good. It is used up."""
        row = await self.db.find(LoginTotp, user_id, fresh=True)
        if row is None or not row.enabled or len(code) > 32:
            return False
        if len(code.strip()) == codes.DIGITS:
            return await self._use(row, code.strip(), enabled=True)
        found = await self.db.find(LoginRecovery, _recovery_id(user_id, code), fresh=True)
        if found is None:
            return False
        try:
            await self.db.delete(found)  # only one of two requests can delete it
        except NotFound:
            return False
        return True

    async def stop(self, user_id: str) -> None:
        if (row := await self.db.find(LoginTotp, user_id, fresh=True)) is not None:
            await self.db.delete(row)
        await self._drop_recovery(user_id)

    async def _use(self, row: LoginTotp, code: str, *, enabled: bool) -> bool:
        step = codes.matching_step(self._secret(row), code, self._clock(), row.last_step)
        if step is None:
            return False
        try:
            # The version lets only one of two requests with the same code through.
            await self.db.update(row, last_step=step, enabled=enabled)
        except (Conflict, NotFound):
            return False
        return True

    def _secret(self, row: LoginTotp) -> bytes:
        for key in self._keys:
            try:
                return bytes.fromhex(_native.unseal(key, bytes.fromhex(row.sealed), f"totp:{row.id}"))
            except (ValueError, binascii.Error):
                continue
        raise Forbidden("this two-step login cannot be read. Ask an admin to remove it")

    async def _drop_recovery(self, user_id: str) -> None:
        mine = Select(LoginRecovery).where(LoginRecovery.user_id == user_id).limit(RECOVERY_CODES * 2)
        for row in await self.db.all(mine):
            await self.db.delete(row)
