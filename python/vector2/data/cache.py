"""Worker-local LRU and shared loads for explicitly cached reads."""

import asyncio
import copy
import dataclasses
import math
import pickle
import random
import sys
import time
from collections import Counter, OrderedDict
from contextvars import Context, ContextVar

from vector2.core.errors import DeadlineExceeded, Invalid, Overloaded
from vector2.data import batch
from vector2.data.model import meta_of
from vector2.runtime import pulse
from vector2.runtime.scope import seconds


_MAX_DEPENDENCIES = 1024
_MAX_VERSIONS = 4096
_MAX_KEY_BYTES = 1024 * 1024
_MAX_VALUE_BYTES = 1024 * 1024
_MAX_LOADS = 128
_MAX_WAITERS = 4096
_MAX_KEY_WAITERS = 2048
_LOAD_SECONDS = 30
_CLOSE_SECONDS = 2
_MAX_RETRIES = 8
_MAX_DEPTH = 16
_MAX_LABELS = 512
_METRICS = ("hits", "misses", "shared_waits", "evictions", "bytes")
_ancestry = ContextVar("vector2_cache_ancestry", default=())


def _identity(req):
    if req and req.public:
        return ("public",)
    if req and req.caller is not None:
        return ("tenant", req.caller.tenant, req.caller.user_id, req.caller.permissions, req.caller._limited)
    return None


def _size(value):
    """Conservative accounting. Count repeated values again, including nested JSON."""
    if isinstance(value, type):
        return sys.getsizeof(value)
    total = sys.getsizeof(value)
    if isinstance(value, (tuple, list)):
        total += sum(map(_size, value))
    elif isinstance(value, dict):
        total += sum(_size(k) + _size(v) for k, v in value.items())
    elif dataclasses.is_dataclass(value):
        if hasattr(value, "__dict__"):
            total += sys.getsizeof(vars(value))
        total += sum(_size(getattr(value, f.name)) for f in dataclasses.fields(value))
    return total


@dataclasses.dataclass(slots=True)
class _Entry:
    expiry: float
    cost: int
    deps: frozenset
    value: object
    label: str


@dataclasses.dataclass(slots=True)
class _Flight:
    generation: object
    versions: dict
    wake: asyncio.Future
    task: asyncio.Task | None = None
    waiters: int = 0


class QueryCache:
    """Bounded cache for one worker's app or database. Use on its owning event loop."""

    def __init__(self, settings=None):
        self.limit = settings.cache_entries if settings is not None else 256
        self.budget = settings.cache_bytes if settings is not None else 8 * 1024 * 1024
        self.maximum = settings.cache_max_ttl if settings is not None else 300
        self.entries = OrderedDict()
        self.used = 0
        self.versions = {}
        self._generation = object()
        self._groups = Counter()
        self._totals = Counter()
        self._labels = {}
        self._pending = {}
        self._tasks = set()
        self._waiters = 0
        self._clock_offset = 0.0
        self._closed = False

    def _dependencies(self, model):
        # A parent delete can cascade through intermediate tables that have no
        # cache entries themselves. A set also breaks cycles in the model graph.
        pending = [meta_of(model)]
        tables = set()
        while pending:
            meta = pending.pop()
            if meta.table in tables:
                continue
            tables.add(meta.table)
            if len(tables) > _MAX_DEPENDENCIES:
                return None
            for c in meta.columns.values():
                if c.ref and c.ref.on_delete in ("cascade", "set_null"):
                    pending.append(meta.target(c))
        return tables

    def _now(self):
        return time.monotonic() + self._clock_offset

    def _measure(self, label, metric, amount=1):
        self._totals[metric] += amount
        counts = self._labels.get(label)
        if counts is None and len(self._labels) < _MAX_LABELS:
            counts = self._labels[label] = Counter()
        if counts is not None:
            counts[metric] += amount

    def stats(self, label=None):
        """Report totals or counters for a declared label without returning any cache data."""
        counts = self._totals if label is None else self._labels.get(label, {})
        return {metric: counts.get(metric, 0) for metric in _METRICS}

    def advance(self, amount: float):
        """Move the test clock forward without sleeping."""
        if not math.isfinite(amount) or amount < 0 or not math.isfinite(self._clock_offset + amount):
            raise ValueError("Advance the cache clock by a finite, nonnegative duration.")
        self._clock_offset += amount

    def _remove(self, key, *, eviction=False):
        entry = self.entries.pop(key)
        self.used -= entry.cost
        self._measure(entry.label, "bytes", -entry.cost)
        if eviction:
            self._measure(entry.label, "evictions")
        group = key[0][:2]
        self._groups[group] -= 1
        if not self._groups[group]:
            del self._groups[group]

    def _fit(self, group, cost):
        excess = self.used + cost - self.budget
        if len(self.entries) < self.limit and excess <= 0:
            return True
        now = self._now()
        candidates = []
        removed = Counter()
        newcomer = not self._groups[group]
        for key, entry in self.entries.items():
            owner = key[0][:2]
            expired = now >= entry.expiry
            # A tenant can replace its own entries. Give a new tenant a first
            # place only when a donor still retains an entry after admission.
            if not (expired or owner == group or newcomer and self._groups[owner] - removed[owner] > 1):
                continue
            candidates.append((key, not expired))
            removed[owner] += 1
            excess -= entry.cost
            if excess <= 0:
                for victim, eviction in candidates:
                    self._remove(victim, eviction=eviction)
                return True
        return False

    def _valid(self, flight):
        return flight.generation is self._generation and all(
            self.versions.get(dep) is token for dep, token in flight.versions.items()
        )

    @staticmethod
    def _wake(flight):
        if not flight.wake.done():
            flight.wake.set_result(None)

    def clear(self):
        """Clear stored values and wake anyone whose load must start again."""
        self._generation = object()
        self.versions.clear()
        self.entries.clear()
        self.used = 0
        self._groups.clear()
        self._totals["bytes"] = 0
        for counts in self._labels.values():
            counts["bytes"] = 0
        for flight in self._pending.values():
            self._wake(flight)
        self._pending.clear()

    async def aclose(self):
        """Release cached values and stop loads while closing the worker."""
        self._closed = True
        self.clear()
        tasks = tuple(self._tasks)
        if tasks:
            for task in tasks:
                task.cancel()
            await asyncio.wait(tasks, timeout=_CLOSE_SECONDS)

    def invalidate(self, tables):
        """Invalidate dependency generations for stored results and active loads."""
        if None in tables:
            self.clear()
            return
        for table in tables:
            self.versions.pop(table, None)
        for key, entry in list(self.entries.items()):
            if not tables.isdisjoint(entry.deps):
                self._remove(key)
        for key, flight in list(self._pending.items()):
            if not tables.isdisjoint(flight.versions):
                del self._pending[key]
                self._wake(flight)

    async def _fill(self, key, deps, ttl, call, label, flight):
        clock = asyncio.get_running_loop().time
        stop = clock() + _LOAD_SECONDS
        deadline = asyncio.timeout_at(stop)
        try:
            async with deadline:
                value = await call()
        except TimeoutError:
            if not deadline.expired():
                raise
        if deadline.expired() or clock() >= stop:
            raise DeadlineExceeded("The cache load timed out. Retry or shorten the operation.")
        if not self._valid(flight):
            return
        value = copy.deepcopy(value)
        size = _size(value)
        cost = size + _size((key, tuple(deps), label)) + sys.getsizeof(deps) + 256
        group = key[0][:2]
        if size <= _MAX_VALUE_BYTES and cost <= self.budget and self._fit(group, cost):
            # Earlier expiry scatters refreshes while preserving the advertised TTL.
            expiry = self._now() + ttl * random.uniform(0.9, 1.0)
            self.entries[key] = _Entry(expiry, cost, deps, value, label)
            self._groups[group] += 1
            self.used += cost
            self._measure(label, "bytes", cost)
        return value

    def _finished(self, key, flight, task):
        self._tasks.discard(task)
        if self._pending.get(key) is flight:
            del self._pending[key]
        if not task.cancelled():
            task.exception()
        self._wake(flight)

    def _start(self, key, deps, ttl, call, label, lineage):
        if len(self._tasks) >= _MAX_LOADS:
            raise Overloaded("Too many cache loads are running. Retry later.")
        if len(self.versions) + len(deps.difference(self.versions)) > _MAX_VERSIONS:
            self.clear()
        versions = {dep: self.versions.setdefault(dep, object()) for dep in deps}
        flight = _Flight(self._generation, versions, asyncio.get_running_loop().create_future())
        self._pending[key] = flight
        context = Context()
        context.run(_ancestry.set, (*lineage, (self, key)))
        pulse._link_trace(context)
        task = asyncio.create_task(self._fill(key, deps, ttl, call, label, flight), context=context)
        self._tasks.add(task)
        flight.task = task
        task.add_done_callback(lambda done: self._finished(key, flight, done), context=Context())
        return flight

    async def load(self, key, deps, ttl, call, *, label):
        """Read an isolated value or wait for one load shared by the matching key."""
        ttl = seconds(ttl)
        if not 0 < ttl <= self.maximum:
            raise ValueError(f"cache must be positive and at most {self.maximum:g}s")
        lineage = _ancestry.get()
        if (self, key) in lineage or len(lineage) >= _MAX_DEPTH:
            raise Invalid("A cache load called itself or nested too deeply. Break the cache call chain.")
        for attempt in range(_MAX_RETRIES + 1):
            if self._closed:
                raise Overloaded("The cache is closing. Retry on an active worker.")
            entry = self.entries.get(key)
            if entry is not None:
                if self._now() < entry.expiry:
                    self.entries.move_to_end(key)
                    self._measure(label, "hits")
                    return copy.deepcopy(entry.value)
                self._remove(key)
            if attempt == 0:
                self._measure(label, "misses")
                if _size(key) > _MAX_KEY_BYTES:
                    raise Invalid("The cache key or its dependencies are too large. Reduce the inputs or tags.")
            if self._waiters >= _MAX_WAITERS:
                raise Overloaded("Too many callers are waiting for cache loads. Retry later.")
            flight = self._pending.get(key)
            if flight is None:
                dependencies = deps() if callable(deps) else deps
                if dependencies is None:
                    return await call()
                dependencies = frozenset(dependencies)
                if len(dependencies) > _MAX_DEPENDENCIES:
                    raise Invalid("The cache has too many dependencies. Reduce the tags.")
                flight = self._start(key, dependencies, ttl, call, label, lineage)
            else:
                if flight.waiters >= _MAX_KEY_WAITERS:
                    raise Overloaded("Too many callers are waiting for this cache load. Retry later.")
                self._measure(label, "shared_waits")
            self._waiters += 1
            flight.waiters += 1
            try:
                await asyncio.shield(flight.wake)
                if self._valid(flight):
                    return copy.deepcopy(flight.task.result())
            finally:
                self._waiters -= 1
                flight.waiters -= 1
        raise Overloaded("The cached data changed repeatedly. Retry after the updates finish.")

    async def read(self, db, meta, sql, values, duration):
        """Copy cached results so mutable fields never pass between callers."""
        ttl = seconds(duration)
        if not 0 < ttl <= self.maximum:
            raise ValueError(f"cache must be positive and at most {self.maximum:g}s")
        req = batch.request()
        identity = _identity(req)
        if identity is None:
            return (await db._run(sql, values, meta.reader))[0]
        # Snapshot mutable bindings before another task can change them. Encode the
        # type and value together without reading the opaque key bytes back.
        values = copy.deepcopy(values)
        bound = pickle.dumps(values, protocol=5)
        key = (identity, "query", meta.cls, sql, bound, ttl)
        if _size(key) > _MAX_KEY_BYTES:
            return (await db._run(sql, values, meta.reader))[0]
        caller = req.caller

        async def read_primary(_caller):
            return (await db._run(sql, values, meta.reader))[0]

        read = batch.handler(read_primary, req.where, 0, req.public, False)
        return await self.load(key, lambda: self._dependencies(meta.cls), ttl, lambda: read(caller),
                               label=meta.cls.__name__)
