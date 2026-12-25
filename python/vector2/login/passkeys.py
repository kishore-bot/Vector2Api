"""Passkeys of the users: challenges that work once, and the stored public keys."""

import base64
import hashlib
import secrets
from collections.abc import Callable
from dataclasses import dataclass

from vector2.core.errors import Conflict, Forbidden, Invalid, NotFound
from vector2.data.db import Db
from vector2.data.select import Select
from vector2.login import webauthn
from vector2.login.stored import LoginChallenge, LoginPasskey

MOST_PASSKEYS = 20
_SECONDS = 300
_PRUNE = 100
_REFUSED = "this passkey was not accepted"


@dataclass(frozen=True, slots=True)
class Challenge:
    # For `navigator.credentials`, with userVerification "required". Base64url.
    challenge: str
    rp_id: str
    # The user handle of a new passkey. Empty for a login.
    user_id: str


@dataclass
class NewPasskey:
    name: str
    # `response.clientDataJSON` and `response.attestationObject`, base64url.
    client_data: str
    attestation: str


@dataclass
class PasskeyLogin:
    # `rawId` and the three parts of `response`, base64url.
    credential_id: str
    client_data: str
    authenticator_data: str
    signature: str


@dataclass(frozen=True, slots=True)
class PasskeyInfo:
    id: str
    name: str


def _hash(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class Passkeys:
    def __init__(self, db: Db, rp_id: str, origins: tuple[str, ...], clock: Callable[[], float]):
        self.db, self._site, self._clock = db, webauthn.Site(rp_id, origins), clock

    async def challenge(self, user_id: str = "") -> Challenge:
        """A new challenge: for a new passkey of `user_id`, or without it for a login."""
        now = int(self._clock())
        old = Select(LoginChallenge).where(LoginChallenge.expires <= now).limit(_PRUNE)
        for row in await self.db.all(old):
            await self._take(row)
        challenge = base64.urlsafe_b64encode(secrets.token_bytes(32)).rstrip(b"=").decode("ascii")
        await self.db.add(LoginChallenge(id=_hash(challenge.encode()), user_id=user_id, expires=now + _SECONDS))
        return Challenge(challenge, self._site.rp_id, user_id)

    async def register(self, user_id: str, new: NewPasskey) -> PasskeyInfo:
        name = new.name.strip()
        if not 1 <= len(name) <= 64:
            raise Invalid("name: 1 to 64 characters")
        try:
            client = webauthn.decode(new.client_data)
            challenge = webauthn.challenge_of(client)
            await self._spend(challenge, user_id)
            made = webauthn.registration(client, webauthn.decode(new.attestation), challenge, self._site)
        except ValueError:
            raise Forbidden(_REFUSED) from None
        if len(await self.of(user_id)) >= MOST_PASSKEYS:
            raise Conflict(f"a user has at most {MOST_PASSKEYS} passkeys")
        row = LoginPasskey(id=_hash(made.id), user_id=user_id, name=name, algorithm=made.algorithm,
                           public_key=made.public_key.hex(), counter=made.counter)
        try:
            await self.db.add(row)
        except Conflict:
            raise Conflict("this passkey is registered already") from None
        return PasskeyInfo(row.id, name)

    async def verify(self, login: PasskeyLogin) -> str:
        """The user of a good login with a passkey."""
        try:
            client = webauthn.decode(login.client_data)
            challenge = webauthn.challenge_of(client)
            await self._spend(challenge, "")
            credential_id = webauthn.decode(login.credential_id)
            row = await self.db.find(LoginPasskey, _hash(credential_id), fresh=True)
            if row is None:
                raise ValueError("unknown")
            stored = webauthn.Credential(credential_id, row.algorithm, bytes.fromhex(row.public_key), row.counter)
            counter = webauthn.assertion(client, webauthn.decode(login.authenticator_data),
                                         webauthn.decode(login.signature), challenge, self._site, stored)
            await self.db.update(row, counter=counter)
        except (ValueError, Conflict, NotFound):
            raise Forbidden(_REFUSED) from None
        return row.user_id

    async def of(self, user_id: str) -> list[LoginPasskey]:
        mine = Select(LoginPasskey).where(LoginPasskey.user_id == user_id)
        return await self.db.all(mine.order(LoginPasskey.id.asc()).limit(MOST_PASSKEYS + 1))

    async def remove(self, user_id: str, id: str) -> None:
        row = await self.db.find(LoginPasskey, id, fresh=True) if len(id) <= 64 else None
        if row is None or row.user_id != user_id:
            raise NotFound("there is no such passkey")
        await self.db.delete(row)

    async def _spend(self, challenge: str, user_id: str) -> None:
        """Uses up a challenge that was made for this purpose."""
        row = await self.db.find(LoginChallenge, _hash(challenge.encode()), fresh=True) if challenge.isascii() else None
        if row is None or not await self._take(row) or row.user_id != user_id or row.expires <= self._clock():
            raise ValueError("no such challenge")

    async def _take(self, row: LoginChallenge) -> bool:
        try:
            await self.db.delete(row)
        except NotFound:
            return False
        return True
