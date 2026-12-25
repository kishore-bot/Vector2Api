"""Bounded, best-effort SQLite storage for the engine's redacted Pulse records."""

import asyncio
import json
import logging
import os
import re
import sqlite3
import stat
import time
from collections.abc import Callable
from contextlib import asynccontextmanager, closing, contextmanager
from pathlib import Path
from uuid import uuid4

from vector2.runtime.pulse_live import CACHE_FIELDS, POOL_FIELDS, TRANSPORT_FIELDS

_NAME = "pulse.sqlite3"
_LIMIT = 10_000
_ROW_BYTES = 16 * 1024
_DB_BYTES = 256 * 1024 * 1024
_INTERVAL = 0.25
_LIVE_INTERVAL = 1.0
_LIVE_TTL = 5.0
_LIVE_LIMIT = 64
_WRITE_BUSY_SECONDS = 0.1
_READ_BUSY_SECONDS = 1.0
_READ_RETRY_SECONDS = 0.01
_LOGGER = logging.getLogger(__name__)
_MESSAGE = "Use a private, writable local .vector directory and a valid Pulse database."
_ROUTE = re.compile(r"[a-zA-Z0-9/{}._-]{1,256}")
_SESSION = re.compile(r"[0-9a-f]{32}")
_FIELDS = {"id", "sequence", "route", "status", "outcome", "duration_ns", "tenant",
           "memory_bytes", "in_flight", "spans", "events"}
_SPAN_FIELDS = {"id", "parent", "kind", "start_ns", "duration_ns"}
_EVENT_FIELDS = {"parent", "kind", "at_ns"}
_OUTCOMES = ("completed", "error", "overload", "deadline", "cancelled")
_SPANS = ("admission", "security", "validation", "body", "endpoint", "native", "database",
          "cache", "outside", "file", "lock_wait", "serialization", "response", "manual", "job", "event")
_EVENTS = ("slow_query", "overload", "cancel", "retry", "deadline", "mark", "slow")
_LIVE_COUNTS = ("in_flight", "queue_depth", "served", "shed", "cancelled", "dropped", "overwritten")
_LIVE_RATES = ("requests_per_second", "cpu_percent")
_LIVE_FIELDS = {*_LIVE_COUNTS, *_LIVE_RATES, "updated_at", "rss_bytes", "pool"}


class PulseStoreError(ValueError):
    """The local Pulse database is inaccessible or invalid."""

    code = "E_PULSE_STORE"


class PulseStoreBusy(PulseStoreError):
    """A SQLite lock kept the local Pulse database busy past its timeout."""

    code = "E_PULSE_STORE_BUSY"

    def __init__(self):
        super().__init__("The local Pulse database is busy. Retry in a moment.")


class _Again(Exception):
    """A read met a writer at a bad moment. The next try works, unless the file is broken."""


def _uint(value, bits=64) -> bool:
    return type(value) is int and 0 <= value < 2 ** bits


def _optional_uint(value, bits=64) -> bool:
    return value is None or _uint(value, bits)


def _nonnegative(value) -> bool:
    return type(value) in (int, float) and 0 <= value < 2**64


def _valid_live(sample: dict) -> bool:
    if not isinstance(sample, dict) or sample.keys() - {"cache", "transport"} != _LIVE_FIELDS:
        return False
    pool = sample["pool"]
    cache = sample.get("cache")
    transport = sample.get("transport")
    return (
        all(_uint(sample[field]) for field in _LIVE_COUNTS)
        and all(sample[field] is None or _nonnegative(sample[field]) for field in _LIVE_RATES)
        and _nonnegative(sample["updated_at"])
        and _optional_uint(sample["rss_bytes"])
        and (pool is None or isinstance(pool, dict) and pool.keys() == set(POOL_FIELDS)
             and all(_uint(pool[field]) for field in POOL_FIELDS))
        and ("cache" not in sample or isinstance(cache, dict) and cache.keys() == set(CACHE_FIELDS)
             and all(_uint(cache[field]) for field in CACHE_FIELDS))
        and ("transport" not in sample or isinstance(transport, dict) and transport.keys() == set(TRANSPORT_FIELDS)
             and all(_uint(transport[field]) for field in TRANSPORT_FIELDS))
    )


def _valid_record(record: dict) -> bool:
    if not isinstance(record, dict) or record.keys() != _FIELDS:
        return False
    route = record["route"]
    spans = record["spans"]
    events = record["events"]
    return (
        all(_uint(record[field]) for field in ("id", "sequence", "duration_ns"))
        and all(_optional_uint(record[field]) for field in ("tenant", "memory_bytes", "in_flight"))
        and _optional_uint(record["status"], 16)
        and (route is None or isinstance(route, str) and _ROUTE.fullmatch(route) is not None)
        and record["outcome"] in _OUTCOMES
        and isinstance(spans, list) and len(spans) <= 64
        and all(isinstance(span, dict) and span.keys() == _SPAN_FIELDS
                and _uint(span["id"], 16) and _optional_uint(span["parent"], 16)
                and span["kind"] in _SPANS and _uint(span["start_ns"])
                and _uint(span["duration_ns"]) for span in spans)
        and isinstance(events, list) and len(events) <= 32
        and all(isinstance(event, dict) and event.keys() == _EVENT_FIELDS
                and _optional_uint(event["parent"], 16) and event["kind"] in _EVENTS
                and _uint(event["at_ns"]) for event in events)
    )


@contextmanager
def _directory(folder: Path, write: bool):
    absolute = folder.absolute()
    if ".." in absolute.parts or not hasattr(os, "O_NOFOLLOW"):
        raise PulseStoreError(_MESSAGE)
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    fd = os.open(absolute.anchor, flags)
    try:
        for part in absolute.parts[1:]:
            child = os.open(part, flags, dir_fd=fd)
            os.close(fd)
            fd = child
        info = os.fstat(fd)
        if info.st_uid != os.geteuid() or info.st_mode & 0o022:
            raise PulseStoreError(_MESSAGE)
        if write:
            try:
                os.mkdir(".vector", mode=0o700, dir_fd=fd)
            except FileExistsError:
                pass
        local = os.open(".vector", flags, dir_fd=fd)
        try:
            info = os.fstat(local)
            if info.st_uid != os.geteuid() or info.st_mode & 0o022:
                raise PulseStoreError(_MESSAGE)
            yield local
        finally:
            os.close(local)
    finally:
        os.close(fd)


def _check_file(directory: int, name: str) -> None:
    info = os.stat(name, dir_fd=directory, follow_symlinks=False)
    if info.st_nlink == 0:  # deleted while it was looked at
        raise FileNotFoundError(name)
    if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
            or info.st_uid != os.geteuid() or info.st_mode & 0o077
            or info.st_size > _DB_BYTES + _DB_BYTES // 64):
        raise PulseStoreError(_MESSAGE)


@contextmanager
def _connect(folder: Path, *, write: bool):
    with _directory(folder, write) as directory:
        if write:
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
            for name in (".gitignore", _NAME):
                try:
                    fd = os.open(name, flags, 0o600, dir_fd=directory)
                except FileExistsError:
                    continue
                with os.fdopen(fd, "wb") as file:
                    if name == ".gitignore":
                        file.write(b"*\n")
        _check_file(directory, _NAME)
        for suffix in ("-journal", "-wal", "-shm"):
            try:
                _check_file(directory, _NAME + suffix)
            except FileNotFoundError:
                pass  # SQLite creates and removes its own side files.
        mode = "rw" if write else "ro"
        uri = f"file:/proc/self/fd/{directory}/{_NAME}?mode={mode}"
        timeout = _WRITE_BUSY_SECONDS if write else 0
        try:
            with closing(sqlite3.connect(uri, uri=True, timeout=timeout)) as db:
                db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, _ROW_BYTES * 2)
                db.execute("PRAGMA trusted_schema=OFF")
                yield db
        except sqlite3.Error as error:
            # SQLite stores the primary result code in the low byte.
            code = getattr(error, "sqlite_errorcode", 0) & 0xff
            if code in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED):
                raise PulseStoreBusy() from None
            # A reader saw the journal that a writer removed just then. SQLite then cannot open it,
            # or takes it for one that must be rolled back, which a reader may not do.
            if not write and code in (sqlite3.SQLITE_CANTOPEN, sqlite3.SQLITE_READONLY):
                raise _Again() from None
            raise


def _write(folder: Path, source: str, records: list[dict], capacity: int, *,
           live: dict | None = None, stopped: bool = False) -> None:
    rows = []
    for record in records:
        if not _valid_record(record):
            raise PulseStoreError(_MESSAGE)
        payload = json.dumps(record, ensure_ascii=True, separators=(",", ":"), allow_nan=False)
        if len(payload) > _ROW_BYTES:
            raise PulseStoreError(_MESSAGE)
        rows.append((source, f"{record['sequence']:016x}", payload))
    if live is not None and not _valid_live(live):
        raise PulseStoreError(_MESSAGE)
    with _connect(folder, write=True) as db, db:
        # A rollback journal is bounded by the database pages touched in one
        # transaction, even when another process holds a read transaction.
        db.execute("PRAGMA journal_mode=DELETE")
        page_bytes, = db.execute("PRAGMA page_size").fetchone()
        db.execute(f"PRAGMA max_page_count={_DB_BYTES // page_bytes}")
        db.execute("BEGIN IMMEDIATE")
        db.execute("""CREATE TABLE IF NOT EXISTS pulse_records (
            source TEXT NOT NULL,
            sequence TEXT NOT NULL,
            payload TEXT NOT NULL,
            UNIQUE(source, sequence)
        )""")
        db.executemany("INSERT OR IGNORE INTO pulse_records VALUES (?, ?, ?)", rows)
        db.execute("""DELETE FROM pulse_records WHERE rowid <= (
            SELECT rowid FROM pulse_records ORDER BY rowid DESC LIMIT 1 OFFSET ?
        )""", (capacity,))
        if live is not None or stopped:
            _write_live(db, source, live)


def _write_live(db: sqlite3.Connection, source: str, live: dict | None) -> None:
    db.execute("""CREATE TABLE IF NOT EXISTS pulse_live (
        source TEXT PRIMARY KEY,
        updated_at REAL NOT NULL,
        payload TEXT NOT NULL
    )""")
    now = time.time()
    db.execute("DELETE FROM pulse_live WHERE updated_at < ? OR updated_at > ?", (now - _LIVE_TTL, now))
    if live is None:
        db.execute("DELETE FROM pulse_live WHERE source = ?", (source,))
        return
    db.execute("""INSERT INTO pulse_live VALUES (?, ?, ?)
        ON CONFLICT(source) DO UPDATE SET updated_at=excluded.updated_at, payload=excluded.payload
    """, (source, live["updated_at"], json.dumps(live, separators=(",", ":"), allow_nan=False)))
    db.execute("""DELETE FROM pulse_live WHERE source IN (
        SELECT source FROM pulse_live ORDER BY updated_at DESC, source LIMIT -1 OFFSET ?
    )""", (_LIVE_LIMIT,))


def _read(folder: Path, operation: Callable[[sqlite3.Connection], list[dict]]) -> list[dict]:
    # SQLite can return BUSY without calling its busy handler. Use one deadline
    # for the entire read, with a fresh connection after each lock failure.
    deadline = time.monotonic() + _READ_BUSY_SECONDS
    while True:
        try:
            with _connect(folder, write=False) as db:
                return operation(db)
        except FileNotFoundError:
            return []
        except PulseStoreBusy:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise
            time.sleep(min(_READ_RETRY_SECONDS, remaining))
            if time.monotonic() >= deadline:
                raise
        except _Again:
            if time.monotonic() >= deadline:
                raise PulseStoreError(_MESSAGE) from None
            time.sleep(_READ_RETRY_SECONDS)
        except (OSError, sqlite3.Error, TypeError, ValueError, RecursionError):
            raise PulseStoreError(_MESSAGE) from None


def read_live(folder: Path) -> list[dict]:
    """Read current worker metrics, omitting workers without a recent heartbeat."""
    def samples(db: sqlite3.Connection) -> list[dict]:
        if db.execute(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'pulse_live'"
        ).fetchone() is None:
            return []
        now = time.time()
        rows = db.execute("""SELECT source, updated_at, payload FROM pulse_live
            WHERE updated_at BETWEEN ? AND ? ORDER BY updated_at DESC, source LIMIT ?
        """, (now - _LIVE_TTL, now, _LIVE_LIMIT))
        result = []
        for session, updated_at, payload in rows:
            sample = json.loads(payload)
            if (not isinstance(session, str) or not _SESSION.fullmatch(session)
                    or not _valid_live(sample) or sample["updated_at"] != updated_at):
                raise PulseStoreError(_MESSAGE)
            result.append({"session": session, **sample})
        return result

    return _read(folder, samples)


def read_records(folder: Path, *, limit: int = 100) -> list[dict]:
    """Read the latest local Pulse records in oldest-to-newest order."""
    if not 1 <= limit <= _LIMIT:
        raise PulseStoreError("Choose a Pulse report limit between 1 and 10000.")
    def records(db: sqlite3.Connection) -> list[dict]:
        # A concurrent worker can have created the private file but not
        # committed the table yet.
        if db.execute(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'pulse_records'"
        ).fetchone() is None:
            return []
        rows = db.execute(
            "SELECT source, payload FROM pulse_records ORDER BY rowid DESC LIMIT ?", (limit,)
        ).fetchall()
        result = []
        for session, payload in reversed(rows):
            record = json.loads(payload)
            if not _valid_record(record) or not isinstance(session, str) or not _SESSION.fullmatch(session):
                raise PulseStoreError(_MESSAGE)
            result.append({"session": session, **record})
        return result

    return _read(folder, records)


@asynccontextmanager
async def storage(folder: Path, records: Callable[[int], list[dict]], capacity: int, *,
                  sampler: Callable[[], dict] | None = None):
    """Flush the engine's redacted records off the serving loop and at shutdown."""
    if not 1 <= capacity <= _LIMIT:
        raise PulseStoreError("Choose a Pulse storage capacity between 1 and 10000.")
    source = uuid4().hex
    stop = asyncio.Event()

    def save(cursor: int, initialized: bool, live: dict | None, final: bool) -> int:
        batch = records(cursor)[-capacity:]
        if live is not None:
            from vector2.runtime.profile_metrics import _rss

            live["rss_bytes"] = _rss().get("VmRSS")
            _write(folder, source, batch, capacity, live=live)
        elif final and sampler is not None:
            _write(folder, source, batch, capacity, stopped=True)
        elif batch or not initialized:
            _write(folder, source, batch, capacity)
        return batch[-1]["sequence"] if batch else cursor

    async def flush():
        cursor, last_failures = 0, 0
        next_live = 0.0
        initialized = warned = False
        while True:
            final = stop.is_set()
            try:
                now = time.monotonic()
                live = sampler() if sampler is not None and not final and now >= next_live else None
                cursor = await asyncio.to_thread(save, cursor, initialized, live, final)
                if live is not None:
                    next_live = now + _LIVE_INTERVAL
                initialized = True
            except (OSError, sqlite3.Error, ValueError, RecursionError) as error:
                if final:
                    last_failures += 1
                    if last_failures < 3:
                        await asyncio.sleep(0.05)
                        continue
                if final or not warned:
                    issue = error if isinstance(error, PulseStoreBusy) else PulseStoreError(_MESSAGE)
                    _LOGGER.warning("%s %s", issue.code, issue)
                    warned = True
            if final:
                return
            try:
                await asyncio.wait_for(stop.wait(), timeout=_INTERVAL)
            except TimeoutError:
                pass

    worker = asyncio.create_task(flush())
    try:
        yield
    finally:
        stop.set()
        await worker
