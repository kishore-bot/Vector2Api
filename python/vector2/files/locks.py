"""Exclusive write locks for WebDAV class 2 (RFC 4918, section 7), kept in memory.

A lock covers one file or folder, not the folders below it. Its token is
`opaquelocktoken:<uuid>`. A write to a locked resource needs the token in the
`If` header, as clients send it, or the answer is 423 Locked. A lock ends when
its timeout passes, when UNLOCK sends its token, or when the process restarts.
Locks are per app: a second server process has its own table. The table holds
at most `limit` locks; expired ones go first when it is full.
"""

import time
import uuid
from collections.abc import Callable
from dataclasses import dataclass

from vector2.core.errors import Overloaded

DEFAULT_TIMEOUT = 180
MAX_LOCKS = 10_000
MAX_TIMEOUT = 3600
_TOKEN_IN_IF = "opaquelocktoken:"


@dataclass(slots=True)
class Lock:
    token: str
    expires: float


class Locks:
    """The locks of one app. Only the event loop thread uses it, so it needs no lock."""

    def __init__(self, clock: Callable[[], float] = time.monotonic, *, limit: int = MAX_LOCKS) -> None:
        self._clock = clock
        self._limit = limit
        self._by_key: dict[str, Lock] = {}

    def _live(self, key: str) -> Lock | None:
        lock = self._by_key.get(key)
        if lock is not None and lock.expires <= self._clock():
            del self._by_key[key]
            return None
        return lock

    def take(self, key: str, timeout: float) -> Lock | None:
        """A new exclusive lock on `key`, or None when another one holds it."""
        if self._live(key) is not None:
            return None
        if len(self._by_key) >= self._limit:
            now = self._clock()
            for old in [k for k, held in self._by_key.items() if held.expires <= now]:
                del self._by_key[old]
            if len(self._by_key) >= self._limit:
                raise Overloaded("too many WebDAV locks are held. Try again later")
        lock = Lock(f"opaquelocktoken:{uuid.uuid4()}", self._clock() + timeout)
        self._by_key[key] = lock
        return lock

    def refresh(self, key: str, timeout: float, if_header: str | None) -> Lock | None:
        """Moves the expiry of the lock on `key` when its token is in `If`."""
        lock = self._live(key)
        if lock is None or not holds(lock, if_header):
            return None
        lock.expires = self._clock() + timeout
        return lock

    def release(self, key: str, token: str) -> bool:
        """Ends the lock on `key` when `token` is its token."""
        lock = self._live(key)
        if lock is None or lock.token != token:
            return False
        del self._by_key[key]
        return True

    def blocks(self, key: str, if_header: str | None) -> bool:
        """Whether a write to `key` must be refused: a lock is there and `If` does not hold its token."""
        lock = self._live(key)
        return lock is not None and not holds(lock, if_header)

    def held_under(self, key: str) -> int:
        """How many live locks are on `key` or below it."""
        below = key + "/"
        return sum(1 for name in list(self._by_key)
                   if (name == key or name.startswith(below)) and self._live(name) is not None)

    def blocks_tree(self, key: str, if_header: str | None) -> bool:
        """Like `blocks`, for `key` and every file or folder below it."""
        below = key + "/"
        return any(self.blocks(name, if_header) for name in list(self._by_key)
                   if name == key or name.startswith(below))


def holds(lock: Lock, if_header: str | None) -> bool:
    """Whether an `If` header names the token of `lock`."""
    return bool(if_header) and f"<{lock.token}>" in if_header


def timeout_of(header: str | None) -> float:
    """The first timeout of a `Timeout` header, in seconds. Infinite and bad values get the default."""
    if not header:
        return DEFAULT_TIMEOUT
    first = header.split(",")[0].strip()
    if first.lower().startswith("second-"):
        try:
            return float(min(int(first[7:]), MAX_TIMEOUT))
        except ValueError:
            return DEFAULT_TIMEOUT
    if first.lower() == "infinite":
        return MAX_TIMEOUT
    return DEFAULT_TIMEOUT


def token_in(header: str | None) -> str | None:
    """The first lock token in a `Lock-Token` header, as the client wrote it."""
    if not header or _TOKEN_IN_IF not in header:
        return None
    start = header.index("<") + 1 if "<" in header else 0
    end = header.find(">", start)
    return header[start:end] if end > start else None
