"""Lockout after failed logins, and single-use password reset tokens.

Both keep a bounded amount of state in memory. When they are full, the oldest
entry goes first, so an attacker cannot make them grow without limit.
"""

import hashlib
import secrets
import time
from collections.abc import Callable
from dataclasses import dataclass


@dataclass(slots=True)
class _Strikes:
    count: int
    first: float
    locked_until: float = 0.0


class Lockout:
    """Counts failed logins per account. After `limit` failures within `window`
    seconds, the account is locked for `lock` seconds. A correct password clears
    the count."""

    def __init__(self, *, limit: int = 5, window: float = 900, lock: float = 900,
                 capacity: int = 10_000, clock: Callable[[], float] = time.monotonic) -> None:
        if limit < 1 or window <= 0 or lock <= 0 or capacity < 1:
            raise ValueError("lockout needs limit >= 1 and positive window, lock and capacity")
        self._limit, self._window, self._lock = limit, window, lock
        self._capacity = capacity
        self._clock = clock
        self._strikes: dict[str, _Strikes] = {}

    def locked(self, name: str) -> bool:
        found = self._strikes.get(name)
        return found is not None and found.locked_until > self._clock()

    def failed(self, name: str) -> None:
        now = self._clock()
        found = self._strikes.get(name)
        if found is None or now - found.first > self._window:
            if found is None and len(self._strikes) >= self._capacity:
                del self._strikes[next(iter(self._strikes))]
            found = _Strikes(count=0, first=now)
            self._strikes[name] = found
        found.count += 1
        if found.count >= self._limit:
            found.locked_until = now + self._lock

    def succeeded(self, name: str) -> None:
        self._strikes.pop(name, None)


class ResetTokens:
    """One-time tokens for "forgot my password" links. Only a hash of each token
    is kept, so a copy of the memory does not give a working link."""

    def __init__(self, *, lifetime: float = 1800, capacity: int = 10_000,
                 clock: Callable[[], float] = time.time) -> None:
        if lifetime <= 0 or capacity < 1:
            raise ValueError("reset tokens need a positive lifetime and capacity")
        self._lifetime = lifetime
        self._capacity = capacity
        self._clock = clock
        self._pending: dict[str, tuple[str, float]] = {}

    @staticmethod
    def _key(token: str) -> str:
        return hashlib.sha256(token.encode("utf-8")).hexdigest()

    def issue(self, name: str) -> str:
        """A new token for this account. Older tokens for it stay valid until they
        expire, so a user who asks twice can use the newer link."""
        token = secrets.token_urlsafe(32)
        if len(self._pending) >= self._capacity:
            del self._pending[next(iter(self._pending))]
        self._pending[self._key(token)] = (name, self._clock() + self._lifetime)
        return token

    def forget(self, name: str) -> None:
        """Ends every pending token of this account, after its password changed."""
        for key in [key for key, (owner, _) in self._pending.items() if owner == name]:
            del self._pending[key]

    def redeem(self, token: object) -> str | None:
        """The account name for a valid token, which is then used up. None when it
        is unknown, expired or used already."""
        if not isinstance(token, str) or not token.isascii() or len(token) > 128:
            return None
        found = self._pending.pop(self._key(token), None)
        if found is None:
            return None
        name, expires = found
        return name if expires > self._clock() else None
