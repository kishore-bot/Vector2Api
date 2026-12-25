"""Refresh tokens: `<session>.<secret>`. Each works once and gives the next one. A used one
that comes back was copied, so its whole session ends."""

import hashlib
import hmac
import logging
import secrets
from dataclasses import dataclass

from vector2.core.errors import Conflict, NotFound, Unavailable
from vector2.core.unit import provider
from vector2.data.db import Db
from vector2.data.select import Select
from vector2.login.stored import LoginSession, LoginUser

log = logging.getLogger("vector2.login")
_PRUNE = 100
_TRIES = 10


def _digest(secret: str) -> str:
    return hashlib.sha256(secret.encode("utf-8")).hexdigest()


@dataclass(frozen=True, slots=True)
class Rotated:
    session: LoginSession
    token: str


@provider
class RefreshTokens:
    """The caller runs these calls apart from the command's transaction, so that what they
    end stays ended when the request is then refused."""

    db: Db

    async def start(self, user: LoginUser, *, now: int, seconds: int) -> str:
        await self._prune(user.id, now)
        session, secret = secrets.token_hex(16), secrets.token_urlsafe(32)
        await self.db.add(LoginSession(id=session, user_id=user.id, digest=_digest(secret), epoch=user.epoch,
                                       expires=now + seconds))
        return f"{session}.{secret}"

    async def rotate(self, token: str, *, now: int) -> Rotated | None:
        """The next token of the session, or None when this one is not good."""
        sid, secret = self._split(token)
        row = await self.db.find(LoginSession, sid, fresh=True) if sid else None
        if row is None:
            return None
        if row.expires <= now or not hmac.compare_digest(row.digest, _digest(secret)):
            if row.expires > now:
                log.warning("a used refresh token came back, so its session ends: user=%r", row.user_id)
            await self.end(sid)
            return None
        new = secrets.token_urlsafe(32)
        try:
            # The version lets only one of two requests with the same token through.
            row = await self.db.update(row, digest=_digest(new))
        except (Conflict, NotFound):
            return None
        return Rotated(row, f"{sid}.{new}")

    async def end_of(self, token: str) -> None:
        """Ends the session of this token, for "log out"."""
        sid, _ = self._split(token)
        if sid:
            await self.end(sid)

    async def end(self, sid: str) -> None:
        """Ends the session, or raises: it must never be left open in silence."""
        for _ in range(_TRIES):
            row = await self.db.find(LoginSession, sid, fresh=True)
            if row is None:
                return
            try:
                await self.db.delete(row)
                return
            except NotFound:
                return
            except Conflict:  # it was rotated just now: read it again
                continue
        raise Unavailable("the session could not be ended. Try again")

    async def _prune(self, user_id: str, now: int) -> None:
        old = Select(LoginSession).where(LoginSession.user_id == user_id, LoginSession.expires <= now)
        for row in await self.db.all(old.limit(_PRUNE)):
            await self.end(row.id)

    @staticmethod
    def _split(token: object) -> tuple[str, str]:
        if not isinstance(token, str) or not token.isascii() or len(token) > 128 or token.count(".") != 1:
            return "", ""
        sid, _, secret = token.partition(".")
        return (sid, secret) if len(sid) == 32 and sid.isalnum() else ("", "")
