"""Typed job declarations and the enqueue handle exposed to a unit."""

import dataclasses
import enum
import hashlib
import inspect
import math
import re
from collections.abc import Callable
from contextvars import ContextVar
from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from functools import partial
from typing import Any, overload
from uuid import UUID

from vector2 import _native
from vector2.config.secret import Secret
from vector2.core.errors import Forbidden, Invalid, StartupError
from vector2.core.types import FieldShape, Shape, hints, shape_of
from vector2.core.unit import JOB_MARK, OPERATION_MARK, _validate_allow
from vector2.data import batch
from vector2.runtime.scope import seconds

_MAX_BYTES = 64 * 1024
_MAX_DELAY = 365 * 86400
_job_id: ContextVar[str | None] = ContextVar("vector2_job_id", default=None)


def job_id() -> str:
    """Return the stable ID of the running job, including across retries."""
    value = _job_id.get()
    if value is None:
        raise RuntimeError("Call job_id() from inside a running job.")
    return value


class JobArguments(Invalid):
    """Arguments cannot be stored or decoded with the declared job schema."""

    code = "E_JOB_ARGUMENTS"


@dataclass(frozen=True, slots=True)
class JobMark:
    retries: int
    deadline: float
    concurrency: int
    priority: int
    schedule: Any
    allow: str | None
    aliases: tuple[str, ...] = ()
    relay: bool = False


def _aliases(values, decorator, *, prefix=""):
    if type(values) is not tuple or len(values) > 8:
        raise StartupError(f"Set @{decorator} aliases to a tuple of up to eight old Unit.method names.")
    if any(type(value) is not str or len(prefix) + len(value) > 160
           or not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*", value)
           for value in values) or len(set(values)) != len(values):
        raise StartupError(f"Set @{decorator} aliases to distinct ASCII Unit.method names.")
    return tuple(prefix + value for value in values)


class Job:
    """The enqueue handle for a job declared on a unit."""

    __slots__ = ("_enqueue",)

    def __init__(self, enqueue):
        self._enqueue = enqueue

    async def later(self, *args: Any, after: str | float = 0, **kwargs: Any) -> str:
        """Validate and enqueue the arguments. Return the job's stable ID."""
        return await self._enqueue(args, kwargs, after)


@overload
def job(fn: Callable, /) -> Job: ...


@overload
def job(
    *, retries: int = 3, deadline: str | float = "30s", concurrency: int = 1,
    priority: int = 0, every: str | float | None = None, cron: str | None = None,
    timezone: str = "UTC", allow: str | None = None, aliases: tuple[str, ...] = (),
) -> Callable[[Callable], Job]: ...


def job(
    fn=None, /, *, retries=3, deadline="30s", concurrency=1, priority=0,
    every=None, cron=None, timezone="UTC", allow=None, aliases=(),
):
    """Declare an async unit method to run in the durable PostgreSQL queue."""
    _validate_allow(False, allow)
    for label, value, low, high in (
        ("retries", retries, 0, 20), ("concurrency", concurrency, 1, 64),
        ("priority", priority, -100, 100),
    ):
        if type(value) is not int or not low <= value <= high:
            raise StartupError(f"@job {label} must be an integer from {low} to {high}.")
    try:
        duration = _duration(deadline, 86400)
        interval = None if every is None else _duration(every, _MAX_DELAY)
    except (TypeError, ValueError, OverflowError):
        raise StartupError("Set @job deadline up to 24h and every up to 365 days.") from None
    if duration <= 0:
        raise StartupError("Set @job deadline to a positive duration.")
    if timezone != "UTC" and cron is None:
        raise StartupError("Set a timezone only for a cron job.")
    schedule = None
    if every is not None or cron is not None:
        from vector2.jobs.schedule import Schedule

        if allow is not None:
            raise StartupError("A scheduled job has no caller. Remove allow or the schedule.")
        try:
            schedule = Schedule(every=interval, cron=cron, timezone=timezone)
        except ValueError as error:
            raise StartupError(str(error)) from None
    declared = JobMark(retries, duration, concurrency, priority, schedule, allow, _aliases(aliases, "job"))

    def mark(method):
        if not inspect.iscoroutinefunction(method):
            raise StartupError("@job needs an async def method with -> None.")
        setattr(method, JOB_MARK, declared)
        return method

    return mark if fn is None else mark(fn)


def jobs_of(cls: type):
    """Find job declarations on a unit, including inherited methods."""
    for name in dir(cls):
        member = inspect.getattr_static(cls, name)
        method = getattr(member, "__func__", member)
        mark = getattr(method, JOB_MARK, None)
        if mark is None:
            continue
        where = f"{cls.__name__}.{name}"
        if member is not method or not inspect.iscoroutinefunction(method):
            raise StartupError(f"{where}: use @job on an async instance method.")
        if hasattr(method, OPERATION_MARK):
            raise StartupError(f"{where}: use a separate @job method for background work.")
        yield name, method, mark


class BoundJob:
    """A compiled schema and a job method bound to the app's unit instance."""

    def __init__(self, name: str, method, mark: JobMark, unit, queue):
        self.name = name
        self.retries = mark.retries
        self.deadline = mark.deadline
        self.concurrency = mark.concurrency
        self.priority = mark.priority
        self.schedule = mark.schedule
        self.aliases = mark.aliases
        self.relay = mark.relay
        self._allow = mark.allow
        self._call = partial(method, unit)
        self._queue = queue
        parameters = tuple(inspect.signature(method).parameters.values())
        if not parameters or parameters[0].kind not in (
            inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD,
        ):
            raise StartupError(f"{name}: make the first job parameter self.")
        self._signature = inspect.signature(self._call)
        self.parameters = tuple(self._signature.parameters)
        if len(name) > 160 or not name.isascii():
            raise StartupError("Use an ASCII unit and job name up to 160 characters combined.")
        found = hints(method, name)
        if found.get("return") is not type(None):
            raise StartupError(f"{name}: declare the job return type as -> None.")
        forms = []
        fields = []
        for param in self._signature.parameters.values():
            if param.name == "after" or param.kind not in (
                param.POSITIONAL_OR_KEYWORD, param.KEYWORD_ONLY,
            ):
                raise StartupError(f"{name}: use named parameters and reserve 'after' for later().")
            if param.name not in found:
                raise StartupError(f"{name}.{param.name} needs a type annotation.")
            shape = shape_of(found[param.name], f"{name}.{param.name}")
            fields.append(FieldShape(param.name, shape, param.default is param.empty))
            try:
                default = (
                    None if param.default is param.empty else _arguments_json({"default": param.default})
                )
            except JobArguments:
                raise StartupError(f"{name}.{param.name}: use a storable job default.") from None
            forms.append((param.name, param.kind.name, _fingerprint(shape, name), default))
        if self.schedule is not None and fields:
            raise StartupError(f"{name}: a scheduled job must take no arguments.")
        self._shape = Shape("object", build=dict, fields=tuple(fields))
        self.schema = hashlib.sha256(repr(forms).encode("utf-8")).hexdigest()

    def encode(self, arguments: dict) -> str:
        """Encode and validate arguments before persisting them."""
        payload = _arguments_json(arguments)
        self.decode(payload)
        return payload

    def decode(self, payload: str | bytes) -> dict:
        """Check stored JSON with the P06 schema and rebuild the typed job arguments."""
        try:
            if len(payload) > _MAX_BYTES:
                raise ValueError
            if isinstance(payload, bytes):
                payload = payload.decode("utf-8")
            if len(payload.encode("utf-8")) > _MAX_BYTES:
                raise ValueError
            decoded, problems = _native.check(self._shape, payload)
            if problems:
                raise ValueError
            return decoded
        except Exception:
            pass
        raise JobArguments(f"{self.name}: pass arguments that fit the job's declared types and size.")

    async def invoke(self, decoded: dict) -> None:
        """Invoke the job body with arguments already checked at dispatch."""
        await self._call(**decoded)

    async def enqueue(self, args: tuple, kwargs: dict, after: str | float) -> str:
        """Persist an enqueue request on the command's transaction when present."""
        request = batch.request()
        caller = request.caller if request and not request.public else None
        if self._allow is not None and (caller is None or self._allow not in caller.permissions):
            raise Forbidden(f"Enqueuing {self.name} requires its declared permission.")
        try:
            bound = self._signature.bind(*args, **kwargs)
            delay = _duration(after, _MAX_DELAY)
        except (TypeError, ValueError, OverflowError):
            raise JobArguments(
                f"{self.name}: pass the declared arguments and set after to a delay up to 365 days."
            ) from None
        bound.apply_defaults()
        payload = self.encode(bound.arguments)

        from vector2.jobs.store import JobStore

        db, offset = self._queue()
        return await JobStore(db).enqueue(
            self.name, self.schema, payload,
            tenant=caller.tenant if caller else None, user_id=caller.user_id if caller else None,
            limited=caller is not None and caller._limited,
            retries=self.retries, priority=self.priority, after=delay, offset=offset,
        )


def _fingerprint(shape: Shape, job_name: str) -> tuple:
    if shape.kind == "secret":
        raise StartupError(f"{job_name}: job arguments cannot use Secret. Read secrets in the job.")
    build = shape.build
    if shape.kind == "choice":
        identity = tuple((key, _type_key(type(value))) for key, value in sorted(build.items()))
    elif shape.kind == "object":
        identity = _type_key(build)
    else:
        identity = None
    fields = tuple(
        (field.name, field.required, _fingerprint(field.shape, job_name))
        for field in shape.fields
    )
    item = _fingerprint(shape.item, job_name) if shape.item else None
    print_ = shape.kind, shape.min, shape.max, shape.nullable, identity, fields, item
    # Only when set, so jobs that are queued already keep their fingerprint.
    rules = (shape.format, shape.schemes, shape.pattern)
    return (*print_, rules) if any(rules) else print_


def _type_key(cls: type) -> tuple[str, str]:
    return cls.__module__, cls.__qualname__


def _duration(value: str | float, maximum: float) -> float:
    if type(value) not in (str, float, int) or (isinstance(value, str) and len(value) > 32):
        raise ValueError
    result = seconds(value)
    if not math.isfinite(result) or not 0 <= result <= maximum:
        raise ValueError
    return result


def _arguments_json(arguments: dict) -> str:
    budget = _MAX_BYTES

    def visit(value, depth):
        nonlocal budget
        if depth > 64 or isinstance(value, Secret):
            raise ValueError
        budget -= 1 + (len(value) if type(value) is str else 0)
        if budget < 0:
            raise ValueError
        kind = type(value)
        if kind in (str, float, bool) or value is None:
            return value
        if kind is int:
            if not -(2**63) <= value < 2**63:
                raise ValueError
            return value
        if isinstance(value, enum.Enum):
            return visit(value.value, depth + 1)
        if isinstance(value, date):
            if getattr(value, "tzinfo", True) is None:
                raise ValueError
            return visit(value.isoformat(), depth + 1)
        if isinstance(value, UUID):
            return visit(str(value), depth + 1)
        if isinstance(value, Decimal):
            return visit(str(value), depth + 1)
        if kind is list:
            return [visit(item, depth + 1) for item in value]
        if kind is dict:
            if len(value) > budget or any(type(key) is not str for key in value):
                raise ValueError
            return {visit(key, depth + 1): visit(item, depth + 1) for key, item in value.items()}
        if dataclasses.is_dataclass(value) and not isinstance(value, type):
            return {
                visit(field.name, depth + 1): visit(getattr(value, field.name), depth + 1)
                for field in dataclasses.fields(value) if field.init
            }
        raise ValueError

    try:
        encoded = str(_native.encode(visit(arguments, 0)))
        if len(encoded.encode("utf-8")) <= _MAX_BYTES:
            return encoded
    except Exception:
        pass
    raise JobArguments("Pass valid job arguments up to 64 KiB without Secret values.")
