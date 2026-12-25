"""Typed method caching on the worker's shared ORM cache."""

import inspect
from contextvars import ContextVar
from dataclasses import dataclass
from functools import wraps
from typing import Literal

from vector2 import _native
from vector2.core.errors import Forbidden, Invalid, StartupError
from vector2.core.types import FieldShape, Shape, hints, shape_of
from vector2.core.unit import JOB_MARK, OPERATION_MARK, READ_METHODS, Caller, _validate_allow
lazy from vector2.data import batch
lazy from vector2.data.tenant import is_unscoped
lazy from vector2.data.tx import current, stage_cache_invalidation
from vector2.runtime import pulse
from vector2.runtime.scope import seconds

CACHE_MARK = "__vector_cached__"
_MAX_TAGS = 32
_MAX_TAG_LENGTH = 128
_MAX_KEY_BYTES = 64 * 1024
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


async def invalidate(*tags: str) -> None:
    """Invalidate tags in the active worker after a successful transaction commit."""
    if not tags or len(tags) > 1024 or not all(map(_valid_tag, tags)):
        raise Invalid("Pass between 1 and 1024 valid cache tags.")
    active = _active.get()
    if active is not None and batch.request() is not None:
        stage_cache_invalidation(active[0], {("tag", tag) for tag in tags})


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


def _shape(hint, where):
    shape = shape_of(hint, where)

    def reject_secret(value):
        if value.kind == "secret":
            raise StartupError(f"{where}: cache arguments and results cannot use Secret.")
        if value.item is not None:
            reject_secret(value.item)
        for field in value.fields:
            reject_secret(field.shape)

    reject_secret(shape)
    return shape


def _project(shape, value):
    """Write declared dataclass fields, excluding derived fields with init=False."""
    if value is None:
        return None
    if shape.kind == "object":
        if type(value) is not shape.build:
            raise ValueError
        return {f.name: _project(f.shape, getattr(value, f.name)) for f in shape.fields}
    if shape.kind == "list":
        if type(value) is not list or not shape.min <= len(value) <= shape.max:
            raise ValueError
        return [_project(shape.item, item) for item in value]
    return value


def _checked(shape, payload):
    value, problems = _native.check(shape, payload)
    if problems:
        raise ValueError
    return value


def bind_cached(where, method, mark, unit, get_cache, events):
    """Compile a unit's cached method and bind it to the current app."""
    from vector2.events.api import LISTEN_MARK

    if not inspect.isfunction(method) or not inspect.iscoroutinefunction(method):
        raise StartupError(f"{where}: put @cached on an async instance method.")
    if getattr(method, "__vector_paid__", False):
        # A cache hit would skip the payment gate and serve the paid answer for free.
        raise StartupError(f"{where}: a paid operation cannot be cached. Take @cached off it.")
    if hasattr(method, JOB_MARK) or hasattr(method, LISTEN_MARK):
        raise StartupError(f"{where}: use a separate cached method from the job or listener.")
    operation = getattr(method, OPERATION_MARK, None)
    if operation is not None and (operation.method not in READ_METHODS or operation.streams or operation.replica):
        raise StartupError(f"{where}: combine @cached only with a primary, non-streaming @query.")
    if operation is not None and operation.public != (mark.share == "public"):
        raise StartupError(f"{where}: use share='public' and public=True together on a cached query.")
    call = method.__get__(unit)
    signature = inspect.signature(call)
    if events is not None:
        from vector2.core.contract import _event_context

        call = _event_context(call, events, where, False)
    found = hints(method, where)
    if "return" not in found:
        raise StartupError(f"{where}: annotate the cached return type.")
    result = None if found["return"] is type(None) else _shape(found["return"], f"{where} return")
    fields = []
    for param in signature.parameters.values():
        if param.name not in found or param.kind not in (param.POSITIONAL_OR_KEYWORD, param.KEYWORD_ONLY):
            raise StartupError(f"{where}: use named, typed cache parameters.")
        fields.append(FieldShape(param.name, _shape(found[param.name], f"{where}.{param.name}"), True))
    inputs = Shape("object", build=dict, fields=tuple(fields))
    permissions = tuple(p for p in (mark.allow, operation.allow if operation else None)
                        if p and p != "signed-in")
    deps = frozenset(("tag", tag) for tag in mark.tags)
    public = mark.share == "public"

    async def calculate(_caller, payload):
        try:
            snapshot = _checked(inputs, payload)
        except (TypeError, ValueError, OverflowError):
            raise Invalid(f"{where}: pass arguments matching the cache declaration.") from None
        value = await call(**snapshot)
        try:
            if result is None:
                if value is not None:
                    raise ValueError
                return None
            payload = str(_native.encode(_project(result, value)))
            _checked(result, payload)
            return payload
        except (TypeError, ValueError, OverflowError):
            raise Invalid(f"{where}: return a value matching the cache declaration.") from None

    load = cache_context(batch.handler(calculate, where, 0, public, False), get_cache)

    @wraps(call)
    async def wrapped(*args, **kwargs):
        request = batch.request()
        caller = request.caller if request is not None and not request.public else None
        if permissions and (caller is None or any(p not in caller.permissions for p in permissions)):
            raise Forbidden(f"{where} requires its declared permissions.")
        cache = get_cache()
        transaction = current()
        if (cache is None or _active.get() != (cache, True) or request is None or request.replica or is_unscoped()
                or request.only  # these rows are for this caller alone
                or (transaction is not None and (transaction.tx._begun is not None or transaction.tx._cache_staged))):
            return await call(*args, **kwargs)
        if public and request.public:
            identity = ("public",)
        elif not public and caller is not None and (mark.share == "tenant" or caller.user_id):
            identity = ("tenant", caller.tenant, None if mark.share == "tenant" else caller.user_id, caller.permissions,
                        caller._limited)  # a key and its owner never share an entry
        else:
            return await call(*args, **kwargs)

        try:
            bound = signature.bind(*args, **kwargs)
            bound.apply_defaults()
            payload = str(_native.encode({f.name: _project(f.shape, bound.arguments[f.name]) for f in fields}))
        except (TypeError, ValueError, OverflowError):
            raise Invalid(f"{where}: pass arguments matching the cache declaration.") from None
        if len(payload.encode("utf-8")) > _MAX_KEY_BYTES:
            return await call(*args, **kwargs)

        async def detached():
            load_caller = None if caller is None else Caller._with_roles(
                caller.tenant, "" if mark.share == "tenant" else caller.user_id, caller.permissions, caller._claims,
                caller._limited,
            )
            return await load(load_caller, payload)

        with pulse._during("cache"):
            value = await cache.load((identity, "method", where, payload), deps, mark.ttl, detached, label=where)
        return None if result is None else _checked(result, value)

    return wrapped
