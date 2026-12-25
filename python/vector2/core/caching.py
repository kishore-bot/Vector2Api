"""Typed method caching on the worker's shared ORM cache."""

import inspect
from contextvars import ContextVar
from dataclasses import dataclass
from functools import wraps
from typing import Literal

from vector2.core.errors import StartupError
from vector2.core.unit import _validate_allow
from vector2.runtime.scope import seconds

CACHE_MARK = "__vector_cached__"
_MAX_TAGS = 32
_MAX_TAG_LENGTH = 128
_active = ContextVar("vector2_method_cache", default=None)


@dataclass(frozen=True, slots=True)
class CachedMethod:
    """Public metadata for a declared cached method."""

    ttl: float
    tags: tuple[str, ...]
    share: str
    allow: str | None


def _valid_tag(tag):
    return (type(tag) is str and 0 < len(tag) <= _MAX_TAG_LENGTH
            and tag.isascii() and all(ch.isalnum() or ch in "_.:-" for ch in tag))


def cached(*, ttl: str | float, tags: tuple[str, ...] = (),
           share: Literal["user", "tenant", "public"] = "user", allow: str | None = None):
    """Cache a typed async unit method and export it through its contract."""
    try:
        duration = seconds(ttl) if type(ttl) in (str, int, float) else 0
    except (OverflowError, ValueError):
        duration = 0
    if not 0 < duration <= 86400:
        raise StartupError("Set a cache TTL between zero and 24 hours.")
    if type(tags) is not tuple or len(tags) > _MAX_TAGS or not all(map(_valid_tag, tags)):
        raise StartupError("Declare up to 32 cache tags of 1 to 128 ASCII letters, digits, or _.:-.")
    if share not in ("user", "tenant", "public"):
        raise StartupError("Set cache share to 'user', 'tenant' or 'public'.")
    _validate_allow(share == "public", allow)
    mark = CachedMethod(duration, tuple(dict.fromkeys(tags)), share, allow)

    def decorate(method):
        setattr(method, CACHE_MARK, mark)
        return method

    return decorate




def cache_context(call, get_cache, *, shared=True):
    """Make invalidation available during an opted-in app operation."""
    @wraps(call)
    async def in_app(*args, **kwargs):
        cache = get_cache()
        token = _active.set(None if cache is None else (cache, shared))
        try:
            return await call(*args, **kwargs)
        finally:
            _active.reset(token)

    return in_app


def cached_methods(cls):
    """Find declarations, including methods inherited from a base class."""
    for name in dir(cls):
        member = inspect.getattr_static(cls, name)
        method = getattr(member, "__func__", member)
        mark = getattr(member, CACHE_MARK, None) or getattr(method, CACHE_MARK, None)
        if mark is not None:
            yield name, member, mark




