"""Bounded job execution and lease supervision in one app worker."""

import asyncio
import logging
import math
import random
from collections import Counter
from contextlib import asynccontextmanager, nullcontext
from contextvars import Context
from dataclasses import dataclass
from typing import Annotated

from vector2.core.errors import StartupError, VectorError
from vector2.core.unit import Caller, Range
from vector2.data import batch
from vector2.data.tx import current
from vector2.jobs.api import JobArguments, _job_id
from vector2.jobs.store import JobStore
from vector2.runtime.pulse import job_trace
from vector2.runtime.scope import scope

_log = logging.getLogger("vector2")
# The coarsest timer step of a supported event loop (uvloop: 1 ms).
_TIMER_STEP = 0.001
_TIDY_SECONDS = 10
_SCHEDULE_REFRESH_SECONDS = 60


@dataclass(frozen=True)
class JobSettings:
    """Worker limits, retry timing and retention for the jobs section."""

    concurrency: Annotated[int, Range(1, 256)] = 8
    lease_seconds: Annotated[float, Range(0.15, 3600)] = 30
    poll_seconds: Annotated[float, Range(0.01, 60)] = 0.25
    retry_base_seconds: Annotated[float, Range(0.01, 86400)] = 1
    retry_max_seconds: Annotated[float, Range(0.01, 86400)] = 300
    finished_retention_days: Annotated[int, Range(1, 3650)] = 7
    dead_retention_days: Annotated[int, Range(1, 3650)] = 30
    idempotency_retention_days: Annotated[int, Range(1, 3650)] = 1

    def __post_init__(self):
        if self.retry_max_seconds < self.retry_base_seconds:
            raise ValueError("Set jobs.retry_max_seconds at or above jobs.retry_base_seconds")


class _LeaseLost(Exception):
    """The claimant no longer has authority to commit."""


def _labels(error, name):
    kind = type(error)
    code = kind.code if isinstance(error, VectorError) and kind.__module__.startswith("vector2.") else "E_JOB"
    return kind.__name__, code, name


class Runner:
    """Execute jobs registered in one app, sharing its database."""

    def __init__(self, db, definitions, settings: JobSettings, pulse=None, *, events=None, aliases=None, cache=None):
        capacity = db._native.pool_stats()["capacity"]
        if capacity < 3:
            raise StartupError("Set database.pool to at least 3 for jobs, lease control and HTTP")
        self.db = db
        self.definitions = definitions | (aliases or {})
        self.settings = settings
        self.pulse = pulse
        self.events = events
        self.cache = cache
        self.store = JobStore(db)
        # The dispatcher and lease operations share one reservation. Requests
        # may still use the pool while handlers occupy their own connections.
        self.capacity = min(settings.concurrency, capacity - 2)
        self.offset = 0.0
        self._control = asyncio.Lock()
        self._manual = asyncio.Lock()
        self._wake = asyncio.Event()
        self._active = set()
        self._leases = {}
        self._by_type = Counter()
        self._dispatcher = self._tidier = None
        self._stopping = True
        self._stop_at = None
        self._scheduled = tuple(item for item in definitions.values() if item.schedule is not None)
        self._schedule_check_at = {}

    @asynccontextmanager
    async def running(self, *, manual=False, cleanup=2.0):
        """Start the dispatcher, or let a test drive due jobs explicitly."""
        await self.store.check()
        await self._maintenance("unregistered job check", self._warn_unregistered)
        self._stopping = False
        self._stop_at = None
        self._schedule_check_at.clear()
        if not manual:
            self._dispatcher = asyncio.create_task(self._loop(), context=Context())
            self._tidier = asyncio.create_task(self._tidy_loop(), context=Context())
        try:
            yield self
        finally:
            await self.drain(timeout=cleanup)

    def stop_claiming(self):
        """Stop taking new work while allowing active jobs to finish."""
        self._stopping = True
        if self._stop_at is None:
            self._stop_at = asyncio.get_running_loop().time()
        self._wake.set()

    async def drain(self, timeout=2.0):
        """Wait for running jobs, then cancel them and return their live leases."""
        self.stop_claiming()
        pending = {*self._active}
        if self._dispatcher is not None:
            pending.add(self._dispatcher)
        if self._tidier is not None:
            self._tidier.cancel()
            pending.add(self._tidier)
        try:
            if pending:
                left = max(0, self._stop_at + timeout - asyncio.get_running_loop().time())
                _, pending = await asyncio.wait(pending, timeout=left)
        finally:
            for task in pending:
                if lease := self._leases.get(task):
                    lease.set()
            for task in pending:
                task.cancel()
            if pending:
                _, unfinished = await asyncio.wait(pending, timeout=1.0)
                if unfinished:
                    _log.error("%d job tasks ignored cancellation", len(unfinished))
            self._dispatcher = self._tidier = None

    def advance_clock(self, seconds):
        """Move the test clock forward without moving the PostgreSQL server clock."""
        if (isinstance(seconds, bool) or not isinstance(seconds, (int, float)) or
                not math.isfinite(seconds) or not 0 <= seconds <= 366 * 86400):
            raise ValueError("Move the job clock forward by a finite number of seconds up to 366 days")
        self.offset += seconds

    async def run_due(self, *, max_jobs=1000):
        """Start and wait for due attempts, up to the supplied test limit."""
        if not isinstance(max_jobs, int) or not 1 <= max_jobs <= 10000:
            raise ValueError("Set max_jobs to an integer between 1 and 10000")
        if self._stopping or self._dispatcher is not None:
            raise RuntimeError("Run due jobs while the runner is open in manual mode")
        async with self._manual:
            # Run schedule transactions in their own context even if TestApp
            # was called from a task with a database request already active.
            scheduler = asyncio.create_task(self._schedule(), context=Context())
            await scheduler
            started = 0
            while not self._stopping:
                added = await self._fill(max_jobs - started)
                started += added
                if not self._active:
                    break
                await asyncio.wait(self._active, return_when=asyncio.FIRST_COMPLETED)
            return started

    async def _loop(self):
        loop = asyncio.get_running_loop()
        schedule_at = 0.0
        while not self._stopping:
            self._wake.clear()
            now = loop.time()
            if now >= schedule_at:
                schedule_at = now + self.settings.poll_seconds
                await self._maintenance("schedule", self._schedule)
            await self._maintenance("claim", self._fill)
            try:
                await asyncio.wait_for(self._wake.wait(), timeout=self.settings.poll_seconds)
            except TimeoutError:
                pass

    async def _maintenance(self, place, call):
        try:
            return await call()
        except Exception as error:
            _log.warning("job %s failed (%s)", place, type(error).__name__)

    async def _warn_unregistered(self):
        async for name, count in self.store.unregistered(self.definitions):
            _log.warning("Unregistered job %s has %d unfinished rows. Restore its declaration or add an alias.",
                         name, count)

    async def _schedule(self):
        loop = asyncio.get_running_loop()
        for item in self._scheduled:
            if self._stopping:
                break
            if loop.time() + self.offset < self._schedule_check_at.get(item.name, 0):
                continue
            async with self._control:
                checked_at = loop.time() + self.offset
                _, delay = await self.store._schedule_poll(
                    item.name, item.schema, item.encode({}), retries=item.retries, priority=item.priority,
                    schedule_key=f"{item.name}:{item.schedule.key}", next_after=item.schedule.next_after,
                    offset=self.offset,
                )
                if delay is not None:
                    # Refresh long waits periodically in case the database clock steps.
                    self._schedule_check_at[item.name] = checked_at + min(delay, _SCHEDULE_REFRESH_SECONDS)

    async def _tidy_loop(self):
        while not self._stopping:
            await self._maintenance("tidy", self._tidy)
            await asyncio.sleep(_TIDY_SECONDS)

    async def _tidy(self):
        await self.store.tidy(
            finished_days=self.settings.finished_retention_days, dead_days=self.settings.dead_retention_days,
            key_hours=self.settings.idempotency_retention_days * 24,
            control=self._control,
        )

    async def _fill(self, limit=None):
        loop = asyncio.get_running_loop()
        count = 0
        while not self._stopping and len(self._active) < self.capacity and (limit is None or count < limit):
            async with self._control:
                if self._stopping:
                    break
                names = {name for name, item in self.definitions.items()
                         if self._by_type[item.name] < item.concurrency}
                lease_started = loop.time()
                claim = await self.store.claim(names, self.settings.lease_seconds, offset=self.offset)
            if claim is None:
                # A saturated type may have freed a slot during the query.
                if any(name not in names and self._by_type[item.name] < item.concurrency
                       for name, item in self.definitions.items()):
                    continue
                break
            if self._stopping:
                await self._release(claim)
                break
            count += 1
            self._by_type[self.definitions[claim.name].name] += 1
            lost = asyncio.Event()
            task = asyncio.create_task(self._run(claim, lost, lease_started), context=Context())
            self._active.add(task)
            self._leases[task] = lost
            task.add_done_callback(self._finished)
        return count

    def _finished(self, task):
        self._active.discard(task)
        self._leases.pop(task, None)
        if not task.cancelled() and (error := task.exception()) is not None:
            _log.warning("job supervisor failed (%s)", type(error).__name__)
        self._wake.set()

    async def _heartbeat(self, claim, work, lost, lease_started):
        loop = asyncio.get_running_loop()
        lease = self.settings.lease_seconds
        normal_delay = lease / 3
        retry_delay = min(0.25, lease / 12)
        margin = min(0.05, lease / 10)
        # PostgreSQL grants the lease after the request starts, so the request
        # start time gives a conservative renewal deadline.
        renew_by = lease_started + claim.offset + lease - margin
        check_at = lease_started + normal_delay
        while not work.done():
            now = loop.time()
            await asyncio.sleep(max(0, min(check_at, renew_by - self.offset) - now))
            if work.done():
                return
            deadline = renew_by - self.offset
            # uvloop timers have 1 ms steps and may wake just before the deadline.
            if loop.time() >= deadline - _TIMER_STEP:
                break
            try:
                async with asyncio.timeout_at(deadline), self._control:
                    renewed_at = loop.time()
                    offset = self.offset
                    if renewed_at >= renew_by - offset or not await self.store.renew(claim, lease, offset=offset):
                        break
            except Exception as error:
                _log.warning("job lease renewal failed (%s)", type(error).__name__)
                check_at = loop.time() + retry_delay
            else:
                renew_by = renewed_at + offset + lease - margin
                check_at = renewed_at + normal_delay
        if not work.done():
            lost.set()
            work.cancel()

    async def _run(self, claim, lost, lease_started):
        work = asyncio.create_task(self._attempt(claim, lost))
        heartbeat = asyncio.create_task(self._heartbeat(claim, work, lost, lease_started))
        try:
            # Shield transaction cleanup from a second cancellation by this
            # supervisor, which is also responsible for releasing the lease.
            await asyncio.shield(work)
        except asyncio.CancelledError:
            if asyncio.current_task().cancelling():
                if not work.done():
                    work.cancel()
                await self._release(claim)
                await asyncio.gather(work, return_exceptions=True)
                raise
            if not lost.is_set():
                await self._fail(claim, asyncio.CancelledError())
        finally:
            heartbeat.cancel()
            await asyncio.gather(heartbeat, return_exceptions=True)
            self._by_type[self.definitions[claim.name].name] -= 1

    async def _release(self, claim):
        try:
            async with asyncio.timeout(min(1.0, self.settings.lease_seconds)):
                async with self._control:
                    await self.store.release(claim, offset=self.offset)
        except Exception as error:
            _log.warning("job lease release failed (%s)", type(error).__name__)

    async def _attempt(self, claim, lost):
        item = self.definitions[claim.name]
        try:
            with job_trace(self.pulse, item.name):
                try:
                    arguments = item.decode(claim.payload)
                except JobArguments:
                    if claim.schema == item.schema:
                        raise
                    async with self._control:
                        await self.store.defer_mismatch(claim, offset=self.offset)
                    return
                caller = Caller(claim.tenant, claim.user_id or "") if claim.tenant else None

                async def invoke(_caller):
                    async with self.db.transaction():
                        # A job retries after outside(). Preset the marker so
                        # outside() never logs a handler argument as its label.
                        current().tx.outside = "job"
                        async with scope(deadline=item.deadline):
                            if item.deadline > self.db.transaction_timeout:
                                millis = str(math.ceil(item.deadline * 1000))
                                await self.db._run(
                                    "SELECT set_config('transaction_timeout', $1, true) AS transaction_limit, "
                                    "set_config('idle_in_transaction_session_timeout', $1, true) AS idle_limit",
                                    [millis], internal=True,
                                )
                            await item.invoke(arguments)
                        if lost.is_set() or not await self.store.done(claim, offset=self.offset):
                            raise _LeaseLost()

                token = _job_id.set(claim.id)
                try:
                    with self.events.context(item.name) if self.events is not None else nullcontext():
                        if self.cache is not None:
                            from vector2.core.caching import cache_context

                            invoke = cache_context(invoke, lambda: self.cache, shared=False)
                        await batch.handler(invoke, item.name, 0, False, False)(caller)
                finally:
                    _job_id.reset(token)
        except _LeaseLost:
            return
        except Exception as error:
            if not lost.is_set():
                await self._fail(claim, error)

    async def _fail(self, claim, error):
        item = self.definitions[claim.name]
        retries = item.retries if item.relay else claim.retries
        delay = None
        if not isinstance(error, JobArguments) and claim.attempt <= retries:
            if item.relay:
                # Even at minimum jitter, twenty retries span more than an hour.
                base, maximum = 30, 300
            else:
                base, maximum = self.settings.retry_base_seconds, self.settings.retry_max_seconds
            backoff = base * 2 ** (claim.attempt - 1)
            delay = min(maximum, backoff) * random.uniform(0.75, 1.0)
        async with self._control:
            await self.store.fail(
                claim, error=_labels(error, claim.name), delay=delay, offset=self.offset, retries=retries,
            )
