"""What the core knows of cached methods: their mark, and the cache of the running operation.
`@cached` itself is in `vector2.data.cached`, so an app that uses it loads the part that binds it."""

from contextvars import ContextVar
from functools import wraps


CACHE_MARK = "__vector_cached__"
_active = ContextVar("vector2_method_cache", default=None)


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
